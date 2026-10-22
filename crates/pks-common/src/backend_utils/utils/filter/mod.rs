/// 行过滤和过滤操作求值
use crate::protocol_types::{FilterOp, parse_filter};
use crate::value::{CompactValue, Row};
use regex::Regex as RegexCompiled;
use serde_json::Value;
use std::collections::HashMap;
use std::sync::Mutex;

// regex 缓存常量
const REGEX_CACHE_MAX: usize = 64;
const REGEX_MAX_PATTERN_LEN: usize = 512;

/// 线程安全的正则缓存（在 filter 评估期间共享）。
///
/// 使用 Mutex 包装而非 RwLock，因为 cache 的 workload 是：
///   - 命中路径：只读（快）
///   - 未命中路径：插入（相对少）
///
/// 且 `Mutex` 在无竞争时比 `RwLock` 更轻量。
///
/// 缓存大小限制在 REGEX_CACHE_MAX 以阻止内存放大攻击：
/// 攻击者可提供大量不同 `$regex` 模式，使缓存无限增长。
/// LRU 语义通过 `Vec::retain` + 重新插入实现近似。
#[derive(Default)]
struct RegexCacheInner {
    map: HashMap<String, RegexCompiled>,
    order: Vec<String>, // 最近使用顺序（末尾=最新）
}

static REGEX_CACHE: once_cell::sync::Lazy<Mutex<RegexCacheInner>> =
    once_cell::sync::Lazy::new(|| Mutex::new(RegexCacheInner::default()));

/// 从线程缓存获取已编译的正则；若未命中则编译并插入。
///
/// 安全措施：
/// - 模式长度上限：超长模式被直接拒绝，避免 `Regex::new` 的编译内存放大。
/// - 缓存大小上限：超过上限时淘汰最久未使用的条目。
/// - `RegexBuilder::size_limit`：限制编译后的 NFA/DFA 状态数。
pub fn get_or_compile_regex(pattern: &str) -> Option<RegexCompiled> {
    // 超长模式直接拒绝（避免编译时间 / 内存放大攻击）
    if pattern.len() > REGEX_MAX_PATTERN_LEN {
        tracing::warn!(
            pattern_len = pattern.len(),
            "$regex pattern too long (max {}), rejecting",
            REGEX_MAX_PATTERN_LEN
        );
        return None;
    }
    let mut cache = REGEX_CACHE.lock().ok()?;

    // 命中：移动到末尾（最近使用）后返回 clone
    // 用 .cloned() 将不可变引用转为 owned 值，结束对 cache.map 的借用
    let pattern_owned = pattern.to_string();
    if let Some(re) = cache.map.get(&pattern_owned).cloned() {
        // 更新 order：移除旧位置，追加到末尾
        cache.order.retain(|p| p != &pattern_owned);
        cache.order.push(pattern_owned);
        return Some(re);
    }

    // 未命中：尝试编译。编译失败时返回 None（调用方视为不匹配），
    // 不向调用方暴露编译错误细节，避免信息泄露。
    //
    // 安全：使用 RegexBuilder 设置 size_limit + dfa_size_limit，
    // 防止恶意模式编译出超大 NFA/DFA（状态爆炸 DoS）。
    // 默认 Regex::new 不限制 DFA 大小，攻击者可用 (a|b)* 类模式
    // 触发指数级状态膨胀。限制为 10MB（足够正常正则，挡住病态模式）。
    use regex::RegexBuilder;
    let re = RegexBuilder::new(pattern)
        .size_limit(10 * 1024 * 1024) // 编译产物上限 10MB
        .dfa_size_limit(10 * 1024 * 1024) // DFA 缓存上限 10MB
        .build()
        .ok()?;

    // 缓存淘汰：超过上限时移除最久未使用的 25%
    // 先收集待移除 key（避免在 drain 借用期间再次可变借用 cache.map）
    if cache.map.len() >= REGEX_CACHE_MAX {
        let evict_count = (REGEX_CACHE_MAX / 4).max(1);
        let stale: Vec<String> = cache.order.drain(..evict_count).collect();
        for key in stale {
            cache.map.remove(&key);
        }
    }

    cache.map.insert(pattern.to_string(), re.clone());
    cache.order.push(pattern.to_string());
    Some(re)
}

/// 清空 regex 缓存（测试 / 内存回收时调用）
pub fn clear_regex_cache() {
    if let Ok(mut cache) = REGEX_CACHE.lock() {
        cache.map.clear();
        cache.order.clear();
    }
}

/// Evaluate a single filter op against a CompactValue.
pub fn eval_filter_op(v: &CompactValue, op: &FilterOp) -> bool {
    match op {
        FilterOp::Eq(ev) => v.eq_json(ev),
        // SQL 三值逻辑（plan66 S10 差分 decimal 族实锤）：NULL <> x = UNKNOWN
        // → 行排除。原实现 `!v.eq_json(ev)` 对 NULL 行取反 false 成 true——
        // ne 谓词静默放行全部 NULL 行（fail-open；diff_decimal ne 类 16 条
        // 全表 7 行 vs 期望 6 行实锚）。NULL 语义对其余比较算子已由
        // as_f64().is_some_and 链自然 fail-closed，仅 Ne 需显式守卫。
        FilterOp::Ne(ev) => !v.is_null() && !v.eq_json(ev),
        FilterOp::Gt(n) => v.as_f64().is_some_and(|f| f > *n),
        FilterOp::Gte(n) => v.as_f64().is_some_and(|f| f >= *n),
        FilterOp::Lt(n) => v.as_f64().is_some_and(|f| f < *n),
        FilterOp::Lte(n) => v.as_f64().is_some_and(|f| f <= *n),
        // 字符串范围（plan66 S9）：字典序比较；非字符串行值（数值/NULL/容器）
        // 恒 false（fail-closed，与 Between(NaN,NaN) 同保守方向）。
        FilterOp::StrGt(b) => v.as_str().is_some_and(|s| s > b.as_str()),
        FilterOp::StrGte(b) => v.as_str().is_some_and(|s| s >= b.as_str()),
        FilterOp::StrLt(b) => v.as_str().is_some_and(|s| s < b.as_str()),
        FilterOp::StrLte(b) => v.as_str().is_some_and(|s| s <= b.as_str()),
        FilterOp::StrBetween(lo, hi) => v
            .as_str()
            .is_some_and(|s| s >= lo.as_str() && s <= hi.as_str()),
        FilterOp::In(arr) => arr.iter().any(|av| v.eq_json(av)),
        FilterOp::Nin(arr) => !arr.iter().any(|av| v.eq_json(av)),
        FilterOp::Like(pattern) => v.as_str().is_some_and(|s| wildcard_match(s, pattern)),
        FilterOp::NotLike(pattern) => v.as_str().is_none_or(|s| !wildcard_match(s, pattern)),
        FilterOp::ILike(pattern) => v.as_str().is_some_and(|s| wildcard_match_ci(s, pattern)),
        FilterOp::NotILike(pattern) => v.as_str().is_none_or(|s| !wildcard_match_ci(s, pattern)),
        FilterOp::IsNull(is_null) => {
            if *is_null {
                v.is_null()
            } else {
                !v.is_null()
            }
        }
        FilterOp::Exists(exists) => {
            if *exists {
                true
            } else {
                v.is_null()
            }
        }
        // ReDoS 修复：使用线程级缓存替代每行重新编译。
        // 超长模式被 get_or_compile_regex 拒绝（返回 None），
        // 编译失败的模式同样视为不匹配。
        FilterOp::Regex(pattern) => v
            .as_str()
            .is_some_and(|s| get_or_compile_regex(pattern).is_some_and(|re| re.is_match(s))),
        FilterOp::Between(lo, hi) => v.as_f64().is_some_and(|n| n >= *lo && n <= *hi),
        FilterOp::Contains(substr) => v.as_str().is_some_and(|s| s.contains(substr.as_str())),
        FilterOp::Nor(_) => false,
        FilterOp::Type(type_name) => match type_name.as_str() {
                        "number" => v.as_f64().is_some(),
            "string" => v.as_str().is_some(),
            "bool" => matches!(v, CompactValue::Bool(_)),
            "array" => false,
            "null" => v.is_null(),
            _ => false,
        },
        FilterOp::All(arr) => match v {
            CompactValue::Json(Value::Array(vals)) => arr.iter().all(|required| {
                vals.iter()
                    .any(|item| CompactValue::from_json_value(item.clone()).eq_json(required))
            }),
            _ => false,
        },
        FilterOp::Size(n) => match v {
            CompactValue::Json(Value::Array(vals)) => vals.len() == *n,
            _ => false,
        },
        FilterOp::Not(_) | FilterOp::Or(_) | FilterOp::And(_) => false,
        // 同值多算子 AND（如 {"$gte":36,"$lt":48}）：对同一值逐个求值
        FilterOp::AllOf(ops) => ops.iter().all(|op| eval_filter_op(v, op)),
        // v5.0: 空间谓词
        FilterOp::Within(xmin, ymin, xmax, ymax) => {
            eval_spatial_within(v, *xmin, *ymin, *xmax, *ymax)
        }
        FilterOp::Intersects(xmin, ymin, xmax, ymax) => {
            eval_spatial_intersects(v, *xmin, *ymin, *xmax, *ymax)
        }
        // Near 是 KNN 查询，需要索引支持，行级求值无意义
        FilterOp::Near(_, _, _) => false,
    }
}

// ── v5.0: 空间谓词求值 ──────────────────────────────────────────

/// 从 CompactValue 提取 Point [x, y] 或 Rect [xmin, ymin, xmax, ymax]。
/// CompactValue 中空间数据以 Json(Value::Array) 形式存储。
fn extract_coords(v: &CompactValue) -> Option<Vec<f64>> {
    match v {
        CompactValue::Json(Value::Array(arr)) => arr.iter().map(|x| x.as_f64()).collect(),
        _ => None,
    }
}

/// Within 求值：几何体 MBR 完全落在 bbox (xmin,ymin,xmax,ymax) 内。
/// - Point [x,y]：xmin<=x<=xmax && ymin<=y<=ymax
/// - Rect [x0,y0,x1,y1]：x0>=xmin && y0>=ymin && x1<=xmax && y1<=ymax
fn eval_spatial_within(v: &CompactValue, xmin: f64, ymin: f64, xmax: f64, ymax: f64) -> bool {
    let coords = match extract_coords(v) {
        Some(c) => c,
        None => return false,
    };
    match coords.len() {
        2 => coords.get(0).is_some_and(|&x| x >= xmin && x <= xmax)
            && coords.get(1).is_some_and(|&y| y >= ymin && y <= ymax),
        4 => coords.get(0).is_some_and(|&x| x >= xmin)
            && coords.get(1).is_some_and(|&y| y >= ymin)
            && coords.get(2).is_some_and(|&x| x <= xmax)
            && coords.get(3).is_some_and(|&y| y <= ymax),
        _ => false,
    }
}

/// Intersects 求值：几何体 MBR 与 bbox 相交（AABB 重叠测试）。
/// 两个 AABB 不相交的条件：一方的 xmax < 另一方 xmin（或 ymax < ymin）。
fn eval_spatial_intersects(v: &CompactValue, xmin: f64, ymin: f64, xmax: f64, ymax: f64) -> bool {
    let coords = match extract_coords(v) {
        Some(c) => c,
        None => return false,
    };
    let gxmin = coords.get(0).copied().unwrap_or(f64::NAN);
    let gymin = coords.get(1).copied().unwrap_or(f64::NAN);
    let gxmax = coords.get(coords.len().saturating_sub(2)).copied().unwrap_or(gxmin);
    let gymax = coords.get(coords.len().saturating_sub(1)).copied().unwrap_or(gymin);
    // AABB 相交：两个区间都重叠
    gxmin <= xmax && gxmax >= xmin && gymin <= ymax && gymax >= ymin
}

/// 对组合逻辑操作符（$or/$and/$nor/$not）求值。
///
/// 这些操作符的 filter key 是逻辑关键字（如 "$or"）而非字段名，
/// `row.get(key)` 必然返回 None，因此不能走字段级求值路径，
/// 需直接对子条件（引用 row 内的真实字段）求值。
/// 提取为公共函数以消除 filter_rows 中 4 处重复结构（铁律 22）。
///
/// pub 是为了供 compound/helpers.rs 的 row_matches_conditions 调用，
/// 后者需要在 Row 上对嵌套逻辑 op 求值。
pub fn eval_filter_op_logical(row: &Row, op: &FilterOp) -> bool {
    /// 单个子条件的求值：字段键走字段路径；嵌套逻辑键（$or 组内再嵌 $or——
    /// 翻译层 OR 左结合递归产物，SLT L40046 族实锤）递归回本函数。旧实现
    /// 对嵌套逻辑键 `row.get("$or")`=None → 恒 false，含该形态的整条查询
    /// 静默返回空集（期望 10 行 got 0）。
    fn eval_condition(row: &Row, k: &str, c: &FilterOp) -> bool {
        match c {
            FilterOp::Or(_) | FilterOp::And(_) | FilterOp::Nor(_) | FilterOp::Not(_) => {
                eval_filter_op_logical(row, c)
            }
            _ => row.get(k).is_some_and(|v| eval_filter_op(v, c)),
        }
    }
    match op {
        // $or: 任一条件组全部满足即通过
        FilterOp::Or(groups) => groups.iter().any(|conds| {
            conds
                .iter()
                .all(|(k, c)| eval_condition(row, k, c))
        }),
        // $and: 所有条件组都必须全部满足
        FilterOp::And(groups) => groups.iter().all(|conds| {
            conds
                .iter()
                .all(|(k, c)| eval_condition(row, k, c))
        }),
        // $nor: 所有条件组都不满足（任一组全满足则排除该行）
        FilterOp::Nor(groups) => !groups.iter().any(|conds| {
            conds
                .iter()
                .all(|(k, c)| eval_condition(row, k, c))
        }),
        // $not: 子条件取反（子条件全为真时该操作符返回 false）
        FilterOp::Not(conds) => !conds
            .iter()
            .all(|(k, c)| eval_condition(row, k, c)),
        _ => false,
    }
}

/// 在内存中过滤行数据
///
/// 安全说明：`$regex` 模式通过 `get_or_compile_regex` 统一缓存，
/// 避免每行重新编译导致的 CPU DoS（ReDoS 时间 + 编译开销放大）。
pub fn filter_rows(rows: Vec<Row>, filters: &HashMap<String, Value>) -> Vec<Row> {
    if filters.is_empty() {
        return rows;
    }
    // 预编译所有 $regex 模式以预热缓存；求值统一走 get_or_compile_regex，
    // 不再保留本地 HashMap（旧实现只覆盖顶层 scan 路径，漏掉嵌套 $and/$or）。
    for val in filters.values() {
        if let FilterOp::Regex(ref pattern) = parse_filter("", val) {
            let _ = get_or_compile_regex(pattern);
        }
    }
    rows.into_iter()
        .filter(|row| {
            filters.iter().all(|(key, val)| {
                let op = parse_filter(key, val);
                // 组合操作符（$or/$and/$nor/$not）：filter key 是逻辑关键字，
                // 不对应 row 内字段，row.get(key) 必然 None。
                // 必须前置分支直接求值，否则会落入 None 分支被误判为不匹配。
                if matches!(
                    &op,
                    FilterOp::Or(_) | FilterOp::And(_) | FilterOp::Nor(_) | FilterOp::Not(_)
                ) {
                    return eval_filter_op_logical(row, &op);
                }
                match row.get(key) {
                    Some(row_val) => match op {
                        FilterOp::Eq(ref v) => row_val.eq_json(v),
                        // SQL 三值逻辑（plan66 S10）：NULL <> x = UNKNOWN → 排除。
                        FilterOp::Ne(ref v) => !row_val.is_null() && !row_val.eq_json(v),
                        FilterOp::Gt(n) => row_val.as_f64().is_some_and(|f| f > n),
                        FilterOp::Gte(n) => row_val.as_f64().is_some_and(|f| f >= n),
                        FilterOp::Lt(n) => row_val.as_f64().is_some_and(|f| f < n),
                        FilterOp::Lte(n) => row_val.as_f64().is_some_and(|f| f <= n),
                        // 字符串范围（plan66 S9）：字典序；非字符串行值恒 false。
                        FilterOp::StrGt(ref b) => {
                            row_val.as_str().is_some_and(|s| s > b.as_str())
                        }
                        FilterOp::StrGte(ref b) => {
                            row_val.as_str().is_some_and(|s| s >= b.as_str())
                        }
                        FilterOp::StrLt(ref b) => {
                            row_val.as_str().is_some_and(|s| s < b.as_str())
                        }
                        FilterOp::StrLte(ref b) => {
                            row_val.as_str().is_some_and(|s| s <= b.as_str())
                        }
                        FilterOp::StrBetween(ref lo, ref hi) => row_val
                            .as_str()
                            .is_some_and(|s| s >= lo.as_str() && s <= hi.as_str()),
                        FilterOp::In(ref arr) => arr.iter().any(|v| row_val.eq_json(v)),
                        FilterOp::Nin(ref arr) => !arr.iter().any(|v| row_val.eq_json(v)),
                        FilterOp::Like(ref pattern) => {
                            row_val.as_str().is_some_and(|s| wildcard_match(s, pattern))
                        }
                        FilterOp::NotLike(ref pattern) => {
                            row_val.as_str().is_none_or(|s| !wildcard_match(s, pattern))
                        }
                        FilterOp::ILike(ref pattern) => {
                            row_val.as_str().is_some_and(|s| wildcard_match_ci(s, pattern))
                        }
                        FilterOp::NotILike(ref pattern) => {
                            row_val.as_str().is_none_or(|s| !wildcard_match_ci(s, pattern))
                        }
                        FilterOp::IsNull(is_null) => {
                            if is_null {
                                row_val.is_null()
                            } else {
                                !row_val.is_null()
                            }
                        }
                        FilterOp::Exists(exists) => {
                            if exists {
                                true
                            } else {
                                row_val.is_null()
                            }
                        }
                        FilterOp::Regex(ref pattern) => row_val.as_str().is_some_and(|s| {
                            get_or_compile_regex(pattern).is_some_and(|re| re.is_match(s))
                        }),
                        FilterOp::Between(lo, hi) => {
                            row_val.as_f64().is_some_and(|v| v >= lo && v <= hi)
                        }
                        FilterOp::Contains(ref substr) => row_val
                            .as_str()
                            .is_some_and(|s| s.contains(substr.as_str())),
                        // 组合操作符已在前置 if 分支处理，此处不可达，保留以满足穷尽匹配
                        FilterOp::Not(_)
                        | FilterOp::Or(_)
                        | FilterOp::And(_)
                        | FilterOp::Nor(_) => false,
                        // 同值多算子 AND：对 row_val 逐个求值（同 eval_filter_op 的 AllOf 臂）
                        FilterOp::AllOf(ref ops) => {
                            ops.iter().all(|op| eval_filter_op(row_val, op))
                        }
                        FilterOp::Type(ref type_name) => {
                            eval_filter_op(row_val, &FilterOp::Type(type_name.clone()))
                        }
                        FilterOp::All(ref arr) => {
                            eval_filter_op(row_val, &FilterOp::All(arr.clone()))
                        }
                        FilterOp::Size(n) => eval_filter_op(row_val, &FilterOp::Size(n)),
                        // v5.0: 空间谓词——行级暴力求值（无索引也能工作，只是慢）
                        FilterOp::Within(xmin, ymin, xmax, ymax) => {
                            eval_spatial_within(row_val, xmin, ymin, xmax, ymax)
                        }
                        FilterOp::Intersects(xmin, ymin, xmax, ymax) => {
                            eval_spatial_intersects(row_val, xmin, ymin, xmax, ymax)
                        }
                        // Near 需要索引，行级扫描阶段恒 false
                        FilterOp::Near(_, _, _) => false,
                    },
                    None => matches!(op, FilterOp::IsNull(true)),
                }
            })
        })
        .collect()
}

/// SQL LIKE 模式匹配（通配符 % 和 _）
///
/// §11.25 DoS 修复（2026-09-15）：原递归回溯实现存在组合爆炸——`%b%b%b...c`
/// 模式 × 400 字符输入即可让单次匹配超过 240 秒（MAX_DEPTH=64 只限 % 递归
/// 深度，不拦每层 O(n) 回溯的组合数 C(n,k)）。改用标准贪心双指针 + 最近
/// 锚点回退算法：最坏 O(n×m)，实际接近线性，匹配语义不变。
/// 另：pattern 长度上限 4096（与 $regex 的 512 口径同类，防超长 pattern 的
/// O(n×m) 乘积放大；超限直接 false——超长 pattern 此前也只有"慢"或"错"）。
pub(crate) fn wildcard_match(s: &str, pattern: &str) -> bool {
    // 超长 pattern 直接拒绝（§11.25：O(n×m) 的 m 端上限）
    const MAX_PATTERN_CHARS: usize = 4096;
    if pattern.chars().count() > MAX_PATTERN_CHARS {
        return false;
    }

    // 一次转 char 向量：UTF-8 安全（%/_ 按字符语义），索引即字符下标
    let sv: Vec<char> = s.chars().collect();
    let pv: Vec<char> = pattern.chars().collect();
    let (s_len, p_len) = (sv.len(), pv.len());

    let (mut si, mut pi) = (0usize, 0usize);
    // 最近 % 锚点：回溯时让该 % 多吞一个字符（其余更早 % 不动——
    // 语义等价：早 % 多吞可由近 % 少吞补偿）
    let (mut star_pi, mut star_si) = (usize::MAX, 0usize);

    while si < s_len {
        if pi < p_len && pv[pi] == b'%' as char {
            // 先试 % 匹配零字符
            star_pi = pi;
            star_si = si;
            pi += 1;
        } else if pi < p_len && (pv[pi] == b'_' as char || pv[pi] == sv[si]) {
            si += 1;
            pi += 1;
        } else if star_pi != usize::MAX {
            // 回溯：最近 % 多吞一个字符
            star_si += 1;
            si = star_si;
            pi = star_pi + 1;
        } else {
            return false;
        }
    }
    // s 耗尽：pattern 尾部剩余必须全为 %（吞尾语义）
    while pi < p_len && pv[pi] == b'%' as char {
        pi += 1;
    }
    pi == p_len
}

/// 大小写无关的 `wildcard_match`（SQL `ILike` 语义）：先把 pattern 与待匹配串
/// 都按 Unicode 小写归一后再走同一回溯算法。`%`/`_` 仍按字符语义处理。
pub(crate) fn wildcard_match_ci(s: &str, pattern: &str) -> bool {
    const MAX_PATTERN_CHARS: usize = 4096;
    if pattern.chars().count() > MAX_PATTERN_CHARS {
        return false;
    }
    let sv: Vec<char> = s.chars().flat_map(|c| c.to_lowercase()).collect();
    let pv: Vec<char> = pattern.chars().flat_map(|c| c.to_lowercase()).collect();
    let (s_len, p_len) = (sv.len(), pv.len());
    let (mut si, mut pi) = (0usize, 0usize);
    let (mut star_pi, mut star_si) = (usize::MAX, 0usize);
    while si < s_len {
        if pi < p_len && pv[pi] == b'%' as char {
            star_pi = pi;
            star_si = si;
            pi += 1;
        } else if pi < p_len && (pv[pi] == b'_' as char || pv[pi] == sv[si]) {
            si += 1;
            pi += 1;
        } else if star_pi != usize::MAX {
            star_si += 1;
            si = star_si;
            pi = star_pi + 1;
        } else {
            return false;
        }
    }
    while pi < p_len && pv[pi] == b'%' as char {
        pi += 1;
    }
    pi == p_len
}

#[cfg(test)]
mod tests;
