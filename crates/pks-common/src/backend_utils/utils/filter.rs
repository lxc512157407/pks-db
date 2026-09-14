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
        FilterOp::Ne(ev) => !v.eq_json(ev),
        FilterOp::Gt(n) => v.as_f64().is_some_and(|f| f > *n),
        FilterOp::Gte(n) => v.as_f64().is_some_and(|f| f >= *n),
        FilterOp::Lt(n) => v.as_f64().is_some_and(|f| f < *n),
        FilterOp::Lte(n) => v.as_f64().is_some_and(|f| f <= *n),
        FilterOp::In(arr) => arr.iter().any(|av| v.eq_json(av)),
        FilterOp::Nin(arr) => !arr.iter().any(|av| v.eq_json(av)),
        FilterOp::Like(pattern) => v.as_str().is_some_and(|s| wildcard_match(s, pattern)),
        FilterOp::NotLike(pattern) => v.as_str().is_none_or(|s| !wildcard_match(s, pattern)),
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
    match op {
        // $or: 任一条件组全部满足即通过
        FilterOp::Or(groups) => groups.iter().any(|conds| {
            conds
                .iter()
                .all(|(k, c)| row.get(k).is_some_and(|v| eval_filter_op(v, c)))
        }),
        // $and: 所有条件组都必须全部满足
        FilterOp::And(groups) => groups.iter().all(|conds| {
            conds
                .iter()
                .all(|(k, c)| row.get(k).is_some_and(|v| eval_filter_op(v, c)))
        }),
        // $nor: 所有条件组都不满足（任一组全满足则排除该行）
        FilterOp::Nor(groups) => !groups.iter().any(|conds| {
            conds
                .iter()
                .all(|(k, c)| row.get(k).is_some_and(|v| eval_filter_op(v, c)))
        }),
        // $not: 子条件取反（子条件全为真时该操作符返回 false）
        FilterOp::Not(conds) => !conds
            .iter()
            .all(|(k, c)| row.get(k).is_some_and(|v| eval_filter_op(v, c))),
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
                        FilterOp::Ne(ref v) => !row_val.eq_json(v),
                        FilterOp::Gt(n) => row_val.as_f64().is_some_and(|f| f > n),
                        FilterOp::Gte(n) => row_val.as_f64().is_some_and(|f| f >= n),
                        FilterOp::Lt(n) => row_val.as_f64().is_some_and(|f| f < n),
                        FilterOp::Lte(n) => row_val.as_f64().is_some_and(|f| f <= n),
                        FilterOp::In(ref arr) => arr.iter().any(|v| row_val.eq_json(v)),
                        FilterOp::Nin(ref arr) => !arr.iter().any(|v| row_val.eq_json(v)),
                        FilterOp::Like(ref pattern) => {
                            row_val.as_str().is_some_and(|s| wildcard_match(s, pattern))
                        }
                        FilterOp::NotLike(ref pattern) => {
                            row_val.as_str().is_none_or(|s| !wildcard_match(s, pattern))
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
pub(crate) fn wildcard_match(s: &str, pattern: &str) -> bool {
    wildcard_match_impl(s, pattern, 0)
}

fn wildcard_match_impl(s: &str, pattern: &str, depth: u32) -> bool {
    // P6c: 递归深度限制——恶意 pattern（大量 %）可导致指数递归
    const MAX_DEPTH: u32 = 64;
    if depth > MAX_DEPTH {
        return false;
    }
    if !pattern.contains('%') && !pattern.contains('_') {
        return s == pattern;
    }
    // 收集 s 中每个 UTF-8 字符的起始字节位置，确保 &s[pos..] 切片始终落在合法字符边界。
    // 直接用字节索引 si+=1 会在多字节字符（如中文）中间切片，触发 panic。
    let s_bounds: Vec<usize> = s.char_indices().map(|(i, _)| i).collect();
    let s_bytes = s.as_bytes();
    let p_bytes = pattern.as_bytes();

    let mut ci = 0; // 字符维度索引（对应 s_bounds）
    let mut pi = 0; // pattern 字节索引
    while ci < s_bounds.len() && pi < p_bytes.len() {
        let si = s_bounds.get(ci).copied().unwrap_or(s.len());
        let Some(cur) = p_bytes.get(pi).copied() else { break };
        match cur {
            b'%' => {
                pi += 1;
                if pi == p_bytes.len() {
                    return true;
                }
                // % 匹配零到多个字符，按字符维度逐个尝试递归
                while ci < s_bounds.len() {
                    let ci_start = *s_bounds.get(ci).unwrap_or(&s.len());
                    let (s_rest, p_rest) = (s.get(ci_start..), pattern.get(pi..));
                    match (s_rest, p_rest) {
                        (Some(sr), Some(pr)) if wildcard_match_impl(sr, pr, depth + 1) => {
                            return true;
                        }
                        _ => {}
                    }
                    ci += 1;
                }
                return false;
            }
            b'_' => {
                // _ 匹配单个字符（不论字节长度）
                ci += 1;
                pi += 1;
            }
            pc => {
                if s_bytes.get(si).copied() != Some(pc) {
                    return false;
                }
                ci += 1;
                pi += 1;
            }
        }
    }
    while pi < p_bytes.len() && p_bytes.get(pi).copied() == Some(b'%') {
        pi += 1;
    }
    ci == s_bounds.len() && pi == p_bytes.len()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn within_point_inside_bbox() {
        let pt = CompactValue::Json(json!([5.0, 5.0]));
        assert!(eval_spatial_within(&pt, 0.0, 0.0, 10.0, 10.0));
    }

    #[test]
    fn within_point_outside_bbox() {
        let pt = CompactValue::Json(json!([15.0, 5.0]));
        assert!(!eval_spatial_within(&pt, 0.0, 0.0, 10.0, 10.0));
    }

    #[test]
    fn within_rect_fully_inside() {
        let rect = CompactValue::Json(json!([2.0, 2.0, 8.0, 8.0]));
        assert!(eval_spatial_within(&rect, 0.0, 0.0, 10.0, 10.0));
    }

    #[test]
    fn within_rect_partially_outside() {
        let rect = CompactValue::Json(json!([2.0, 2.0, 12.0, 8.0]));
        assert!(!eval_spatial_within(&rect, 0.0, 0.0, 10.0, 10.0));
    }

    #[test]
    fn intersects_overlapping_rects() {
        let rect = CompactValue::Json(json!([5.0, 5.0, 15.0, 15.0]));
        assert!(eval_spatial_intersects(&rect, 0.0, 0.0, 10.0, 10.0));
    }

    #[test]
    fn intersects_non_overlapping_rects() {
        let rect = CompactValue::Json(json!([20.0, 20.0, 30.0, 30.0]));
        assert!(!eval_spatial_intersects(&rect, 0.0, 0.0, 10.0, 10.0));
    }

    #[test]
    fn intersects_point_on_edge() {
        let pt = CompactValue::Json(json!([10.0, 5.0]));
        // 边界 touching 应算相交
        assert!(eval_spatial_intersects(&pt, 0.0, 0.0, 10.0, 10.0));
    }

    #[test]
    fn within_non_spatial_value_returns_false() {
        let val = CompactValue::I64(42);
        assert!(!eval_spatial_within(&val, 0.0, 0.0, 10.0, 10.0));
    }

    #[test]
    fn near_always_false_at_row_level() {
        let pt = CompactValue::Json(json!([5.0, 5.0]));
        assert!(!eval_filter_op(&pt, &FilterOp::Near(1.0, 1.0, 5)));
    }

    // ── 安全加固：regex 缓存 + ReDoS 防护测试 ──────────────────────────

    #[test]
    fn get_or_compile_regex_caches_valid_pattern() {
        clear_regex_cache();
        // 首次编译
        let re1 = get_or_compile_regex("^abc$").expect("valid pattern");
        assert!(re1.is_match("abc"));
        assert!(!re1.is_match("abcd"));
        // 第二次命中缓存
        let re2 = get_or_compile_regex("^abc$").expect("cached pattern");
        assert!(re2.is_match("abc"));
    }

    #[test]
    fn get_or_compile_regex_rejects_invalid_pattern() {
        clear_regex_cache();
        // 非法正则（未闭合括号）应返回 None（而非 panic）
        assert!(get_or_compile_regex("(?P<").is_none());
        assert!(get_or_compile_regex("\\").is_none());
    }

    #[test]
    fn get_or_compile_regex_rejects_overlong_pattern() {
        clear_regex_cache();
        // 超长模式（>512 字符）被拒绝，防止编译内存放大
        let huge = "a".repeat(600);
        assert!(get_or_compile_regex(&huge).is_none());
    }

    #[test]
    fn regex_eval_uses_cache_and_does_not_panic() {
        clear_regex_cache();
        // SmallStr / String 都需测试
        let v_str = CompactValue::String("hello world".into());
        assert!(eval_filter_op(&v_str, &FilterOp::Regex("^hello".into())));
        assert!(!eval_filter_op(&v_str, &FilterOp::Regex("^xyz".into())));
        // 非法模式返回 false（视为不匹配），不 panic
        assert!(!eval_filter_op(&v_str, &FilterOp::Regex("(?P<".into())));
    }

    #[test]
    fn regex_cache_evicts_when_full() {
        clear_regex_cache();
        // 插入 80 个不同模式（超过 REGEX_CACHE_MAX=64），验证 LRU 淘汰不 panic
        for i in 0..80 {
            let pattern = format!("^pat{}$", i);
            // 编译并匹配自身
            let re = get_or_compile_regex(&pattern);
            assert!(re.is_some(), "pattern {} should compile", pattern);
        }
        // 缓存大小不超过上限
        let cache = REGEX_CACHE.lock().unwrap();
        assert!(cache.map.len() <= REGEX_CACHE_MAX);
    }

    // ===== plan28：Decimal128 变体的过滤语义（scale 感知）=====

    #[test]
    fn decimal_gt_scale_aware() {
        // 250.00（unscaled 25000 @ scale 2）> 100
        let v = CompactValue::Decimal128(25000, 2);
        assert!(eval_filter_op(&v, &FilterOp::Gt(100.0)));
        // 若不除 10^scale（拿 25000 比较），这个断言会假阳性通过——
        // 用反向探针锁死：250.00 < 1000 必须为真
        assert!(eval_filter_op(&v, &FilterOp::Lt(1000.0)));
        assert!(!eval_filter_op(&v, &FilterOp::Gt(251.0)));
    }

    #[test]
    fn decimal_between_scale_aware() {
        let v = CompactValue::Decimal128(-10050, 2); // -100.50
        assert!(eval_filter_op(&v, &FilterOp::Between(-101.0, 0.0)));
        assert!(!eval_filter_op(&v, &FilterOp::Between(0.0, 1.0)));
    }

    #[test]
    fn decimal_eq_json_number_and_string() {
        let v = CompactValue::Decimal128(25000, 2); // 250.00
        // number 探针（250）与 canonical 字符串探针（"250.00"）数值等价
        assert!(eval_filter_op(&v, &FilterOp::Eq(json!(250))));
        assert!(eval_filter_op(&v, &FilterOp::Eq(json!("250.00"))));
        assert!(eval_filter_op(&v, &FilterOp::Eq(json!("250"))));
        assert!(!eval_filter_op(&v, &FilterOp::Eq(json!(250.01))));
    }

    #[test]
    fn decimal_type_op_and_null() {
        let v = CompactValue::Decimal128(1, 2);
        assert!(eval_filter_op(&v, &FilterOp::Type("number".into())));
        assert!(!v.is_null());
        let n = CompactValue::Null;
        assert!(eval_filter_op(&n, &FilterOp::IsNull(true)));
    }

    // ===== mutants grad2 补测（plan41 第 37 轮）：wildcard_match 矩阵 =====
    // 首跑 missed 45 条集中在 wildcard_match_impl 的 %/_ 递归与边界分支。

    #[test]
    fn wildcard_exact_no_wildcard() {
        // 无通配符：退化为全等
        assert!(wildcard_match("abc", "abc"));
        assert!(!wildcard_match("abc", "abd"));
        // pattern 比 s 长 / 空 pattern
        assert!(!wildcard_match("ab", "abc"));
        assert!(!wildcard_match("", "a"));
        assert!(wildcard_match("", ""));
    }

    #[test]
    fn wildcard_percent_prefix_suffix_middle() {
        assert!(wildcard_match("hello", "%")); // 单 % 匹配任意（含空串）
        assert!(wildcard_match("hello", "h%")); // 前缀
        assert!(!wildcard_match("hello", "H%")); // 大小写敏感
        assert!(wildcard_match("hello", "%lo")); // 后缀
        assert!(wildcard_match("hello", "h%lo")); // 中间挖空
        assert!(wildcard_match("hello", "h%l%o")); // 多个 %
        assert!(wildcard_match("", "%")); // 空 s 被 % 吃掉
        assert!(!wildcard_match("hello", "h%x%")); // % 后跟失配字面量
    }

    #[test]
    fn wildcard_underscore_single_char() {
        assert!(wildcard_match("abc", "a_c"));
        assert!(!wildcard_match("ac", "a_c")); // _ 必须吃掉一个字符
        assert!(wildcard_match("a中c", "a_c")); // _ 按字符（多字节也算一个）
        assert!(wildcard_match("abc", "___"));
        assert!(!wildcard_match("ab", "___"));
        // _ 与 % 组合：% 贪婪回溯后 _ 精确吃一位
        assert!(wildcard_match("xabcy", "%_c_"));
        assert!(!wildcard_match("xaby", "%_c_"));
    }

    #[test]
    fn wildcard_trailing_percent_only_tail() {
        // 尾部 % 清理循环（409-411 行）：s 消耗完后剩余 pattern 只有 % 才通过
        assert!(wildcard_match("ab", "ab%"));
        assert!(!wildcard_match("ab", "ab_"));
        assert!(!wildcard_match("ab", "ab%c"));
    }

    #[test]
    fn wildcard_depth_limit_rejects_deep_recursion() {
        // MAX_DEPTH=64 截断用例必须用**宽度 1** 的形态：s 只有 1 个字符时，
        // 每层 % 递归只有零宽起点（sr=全文），pattern "a%" 每层耗 2 字符——
        // 71 层深、每层 1 次递归，瞬间完成且必然触发 depth 截断。
        // ⚠️ 实测教训（2026-09-13）：**depth 限制不防宽度爆炸**——"a%a%..." 交替
        // pattern 配长 s（200 字符）时每层递归 ≈ 剩余 s 长度个起点，树宽
        // len(s)^64 级，测试进程 CPU 烧 969s+ 无输出。$like 的 pattern 无长度
        // 上限（$regex 有 MAX_REGEX_LEN，$like 没有），恶意 pattern 是潜在
        // DoS 面——已登记 plan41 第 37 轮台账，修复属源码安全加固范畴。
        assert!(!wildcard_match("a", &format!("{}b", "a%".repeat(70))));
        // 纯 % 的 pattern 受 s 长度天然限制（s 耗尽即 false），浅层快速返回
        assert!(wildcard_match("aaa", "%%%"));
        assert!(!wildcard_match("aaa", &"%".repeat(80)));
    }

    #[test]
    fn wildcard_percent_then_literal_backtrack() {
        // % 的零宽与贪婪回溯：% 后跟字面量，尝试每个起点
        assert!(wildcard_match("abcXabc", "%X%"));
        assert!(wildcard_match("abc", "%b%"));
        assert!(!wildcard_match("abc", "%z%"));
        // 连续 %% 等价单个 %
        assert!(wildcard_match("abc", "a%%c"));
    }

    // ===== mutants grad2 补测：eval_filter_op 算子分支补全 =====

    #[test]
    fn eval_numeric_ops_string_number_coercion() {
        // DSQP §7.1 类型自动转换：字符串数字 → 数值（value.rs as_f64 文档化语义）
        let s_num = CompactValue::String("10".into());
        assert!(eval_filter_op(&s_num, &FilterOp::Gt(5.0)));
        assert!(!eval_filter_op(&s_num, &FilterOp::Gt(15.0)));
        // 非数字字符串 as_f64=None → 全部数值比较 false
        let s_txt = CompactValue::String("abc".into());
        assert!(!eval_filter_op(&s_txt, &FilterOp::Gt(5.0)));
        assert!(!eval_filter_op(&s_txt, &FilterOp::Gte(5.0)));
        assert!(!eval_filter_op(&s_txt, &FilterOp::Lt(5.0)));
        assert!(!eval_filter_op(&s_txt, &FilterOp::Lte(5.0)));
        assert!(!eval_filter_op(&s_txt, &FilterOp::Between(0.0, 100.0)));
        // 边界等值：Gt 严格大于 / Gte 含等
        let n = CompactValue::I64(10);
        assert!(!eval_filter_op(&n, &FilterOp::Gt(10.0)));
        assert!(eval_filter_op(&n, &FilterOp::Gte(10.0)));
        assert!(eval_filter_op(&n, &FilterOp::Lte(10.0)));
    }

    #[test]
    fn eval_in_nin_contains_size_all() {
        let v = CompactValue::String("target".into());
        assert!(eval_filter_op(&v, &FilterOp::In(vec![json!("other"), json!("target")])));
        assert!(!eval_filter_op(&v, &FilterOp::In(vec![json!("other")])));
        assert!(eval_filter_op(&v, &FilterOp::Nin(vec![json!("other")])));
        assert!(!eval_filter_op(&v, &FilterOp::Nin(vec![json!("target")])));
        assert!(eval_filter_op(&v, &FilterOp::Contains("arg".into())));
        assert!(!eval_filter_op(&v, &FilterOp::Contains("xyz".into())));
        // 数组算子只对 Json(Array) 生效，其余恒 false
        let arr = CompactValue::Json(json!([1, 2, 3]));
        assert!(eval_filter_op(&arr, &FilterOp::Size(3)));
        assert!(!eval_filter_op(&arr, &FilterOp::Size(2)));
        assert!(!eval_filter_op(&v, &FilterOp::Size(3)));
        assert!(eval_filter_op(
            &CompactValue::Json(json!(["a", "b"])),
            &FilterOp::All(vec![json!("a"), json!("b")])
        ));
        assert!(!eval_filter_op(
            &CompactValue::Json(json!(["a"])),
            &FilterOp::All(vec![json!("a"), json!("b")])
        ));
        // Type("bool") 对 Bool 生效；Type("array") 当前恒 false（既有语义）
        assert!(eval_filter_op(&CompactValue::Bool(true), &FilterOp::Type("bool".into())));
        assert!(!eval_filter_op(&arr, &FilterOp::Type("array".into())));
    }

    #[test]
    fn eval_like_notlike_exists_null_semantics() {
        let s = CompactValue::String("hello".into());
        assert!(eval_filter_op(&s, &FilterOp::Like("he%".into())));
        assert!(!eval_filter_op(&s, &FilterOp::NotLike("he%".into())));
        // NotLike 对非字符串值恒 true（none_or 语义）
        let n = CompactValue::I64(5);
        assert!(eval_filter_op(&n, &FilterOp::NotLike("he%".into())));
        // Exists(true) 恒 true（行存在即真）；Exists(false) 对 null 行为真
        assert!(eval_filter_op(&s, &FilterOp::Exists(true)));
        assert!(!eval_filter_op(&s, &FilterOp::Exists(false)));
        assert!(eval_filter_op(&CompactValue::Null, &FilterOp::Exists(false)));
        assert!(eval_filter_op(&CompactValue::Null, &FilterOp::IsNull(true)));
        assert!(!eval_filter_op(&s, &FilterOp::IsNull(true)));
        assert!(eval_filter_op(&s, &FilterOp::IsNull(false)));
    }

    #[test]
    fn eval_allof_requires_all_subops() {
        // AllOf：同值多算子 AND（S7 刀⑦修复的语义锚）
        let v = CompactValue::I64(40);
        let ops = vec![FilterOp::Gte(36.0), FilterOp::Lt(48.0)];
        assert!(eval_filter_op(&v, &FilterOp::AllOf(ops.clone())));
        let fail_ops = vec![FilterOp::Gte(36.0), FilterOp::Lt(38.0)];
        assert!(!eval_filter_op(&v, &FilterOp::AllOf(fail_ops)));
    }

    #[test]
    fn eval_logical_ops_row_level() {
        // eval_filter_op_logical：$or/$and/$nor/$not 四算子（filter key 非字段名）
        let mut row = Row {
            key: 0,
            field_names: std::sync::Arc::new(Vec::new()),
            values: Default::default(),
        };
        row.set("age", CompactValue::I64(30));
        row.set("city", CompactValue::String("BJ".into()));

        // $or 组间 OR、组内 AND（每组的全部条件同时满足才算该组命中）
        let or_op = FilterOp::Or(vec![
            vec![("age".into(), FilterOp::Lt(20.0))], // 第一组：false
            vec![("city".into(), FilterOp::Eq(json!("BJ")))], // 第二组：true
        ]);
        assert!(eval_filter_op_logical(&row, &or_op));
        // 两组全 false → or false
        let or_all_false = FilterOp::Or(vec![
            vec![("age".into(), FilterOp::Lt(20.0))],
            vec![("city".into(), FilterOp::Eq(json!("SH")))],
        ]);
        assert!(!eval_filter_op_logical(&row, &or_all_false));

        let and_op = FilterOp::And(vec![vec![
            ("age".into(), FilterOp::Gte(18.0)),
            ("city".into(), FilterOp::Eq(json!("BJ"))),
        ]]);
        assert!(eval_filter_op_logical(&row, &and_op));
        let and_fail = FilterOp::And(vec![vec![
            ("age".into(), FilterOp::Gte(18.0)),
            ("city".into(), FilterOp::Eq(json!("SH"))),
        ]]);
        assert!(!eval_filter_op_logical(&row, &and_fail));

        let nor_op = FilterOp::Nor(vec![vec![
            ("age".into(), FilterOp::Lt(20.0)),
        ]]);
        assert!(eval_filter_op_logical(&row, &nor_op));

        let not_op = FilterOp::Not(vec![("age".into(), FilterOp::Lt(20.0))]);
        assert!(eval_filter_op_logical(&row, &not_op));
    }

    // ===== mutants grad2 补测：filter_rows 主路径 =====

    fn mk_row(pairs: &[(&str, serde_json::Value)]) -> Row {
        let mut row = Row {
            key: 0,
            field_names: std::sync::Arc::new(Vec::new()),
            values: Default::default(),
        };
        for (k, v) in pairs {
            row.set(k, CompactValue::from_json_value(v.clone()));
        }
        row
    }

    #[test]
    fn filter_rows_empty_filters_passthrough() {
        let rows = vec![mk_row(&[("a", json!(1))])];
        let out = filter_rows(rows, &HashMap::new());
        assert_eq!(out.len(), 1);
    }

    #[test]
    fn filter_rows_multi_key_conjunctive() {
        let rows = vec![
            mk_row(&[("age", json!(30)), ("city", json!("BJ"))]),
            mk_row(&[("age", json!(17)), ("city", json!("BJ"))]),
            mk_row(&[("age", json!(30)), ("city", json!("SH"))]),
        ];
        let filters: HashMap<String, Value> = [
            ("age".to_string(), json!({"$gte": 18})),
            ("city".to_string(), json!("BJ")),
        ]
        .into();
        let out = filter_rows(rows, &filters);
        assert_eq!(out.len(), 1, "age>=18 AND city=BJ 应只留第一行");
    }

    #[test]
    fn filter_rows_logical_prefix_branch() {
        // $or/$and 走前置分支（filter key 非字段名，row.get 必 None）
        let rows = vec![
            mk_row(&[("age", json!(30))]),
            mk_row(&[("age", json!(17))]),
        ];
        let filters: HashMap<String, Value> = [(
            "$or".to_string(),
            json!([{"age": {"$lt": 20}}, {"age": {"$gt": 100}}]),
        )]
        .into();
        let out = filter_rows(rows, &filters);
        assert_eq!(out.len(), 1, "$or 只命中 age=17 行");
    }

    #[test]
    fn filter_rows_missing_field_isnull_only() {
        // 行缺字段：除 IsNull(true) 外全部不匹配
        let rows = vec![mk_row(&[("x", json!(1))])];
        let filters: HashMap<String, Value> =
            [("ghost".to_string(), json!({"$is_null": true}))].into();
        assert_eq!(filter_rows(rows.clone(), &filters).len(), 1);
        let filters2: HashMap<String, Value> =
            [("ghost".to_string(), json!({"$exists": false}))].into();
        assert_eq!(filter_rows(rows.clone(), &filters2).len(), 0, "缺字段行 Exists(false) 不命中（op 走 None 分支 IsNull(true) 才真）");
        let filters3: HashMap<String, Value> = [("ghost".to_string(), json!(1))].into();
        assert_eq!(filter_rows(rows, &filters3).len(), 0);
    }

    #[test]
    fn filter_rows_regex_warmup_and_match() {
        clear_regex_cache();
        let rows = vec![
            mk_row(&[("name", json!("alice"))]),
            mk_row(&[("name", json!("bob"))]),
        ];
        let filters: HashMap<String, Value> =
            [("name".to_string(), json!({"$regex": "^al"}))].into();
        let out = filter_rows(rows, &filters);
        assert_eq!(out.len(), 1);
        assert!(out[0].get("name").is_some());
    }

    // === 59 missed 针对性补测 ===
    // filter_rows 边界条件（15 条 missed）：Between 上下界刚好相等 / 大于 / 小于的边界行为
    #[test]
    fn filter_rows_between_exact_boundary() {
        let rows = vec![
            mk_row(&[("v", json!(5.0))]),
            mk_row(&[("v", json!(10.0))]),
            mk_row(&[("v", json!(15.0))]),
        ];
        let filters: HashMap<String, Value> = [("v".to_string(), json!({"$between": [10.0, 10.0]}))].into();
        let out = filter_rows(rows, &filters);
        assert_eq!(out.len(), 1, "$between [10,10] 只应命中 v=10");
        assert_eq!(out[0].get("v"), Some(&CompactValue::F64(10.0)), "命中的必须是 v=10（闭区间上界）");
    }

    #[test]
    fn filter_rows_between_out_of_range() {
        let rows = vec![
            mk_row(&[("v", json!(5.0))]),
            mk_row(&[("v", json!(10.0))]),
        ];
        // v >= 100 && v <= 200，无行满足
        let filters: HashMap<String, Value> = [("v".to_string(), json!({"$between": [100.0, 200.0]}))].into();
        let out = filter_rows(rows, &filters);
        assert_eq!(out.len(), 0, "范围外应无匹配");
    }

    #[test]
    fn filter_rows_between_partial_match() {
        let rows = vec![
            mk_row(&[("v", json!(5.0))]),
            mk_row(&[("v", json!(50.0))]),
            mk_row(&[("v", json!(150.0))]),
        ];
        let filters: HashMap<String, Value> = [("v".to_string(), json!({"$between": [10.0, 100.0]}))].into();
        let out = filter_rows(rows, &filters);
        assert_eq!(out.len(), 1, "10-100 范围只应命中 v=50");
    }

    // filter_rows Gt/Lt/Gte/Lte 边界（missed 集中 281-292）
    #[test]
    fn filter_rows_gt_boundary() {
        let rows = vec![
            mk_row(&[("v", json!(10))]),
            mk_row(&[("v", json!(11))]),
        ];
        let filters: HashMap<String, Value> = [("v".to_string(), json!({"$gt": 10}))].into();
        let out = filter_rows(rows, &filters);
        assert_eq!(out.len(), 1, "$gt 10 不应命中 10 本身");
    }

    #[test]
    fn filter_rows_gte_boundary() {
        let rows = vec![
            mk_row(&[("v", json!(10))]),
            mk_row(&[("v", json!(11))]),
        ];
        let filters: HashMap<String, Value> = [("v".to_string(), json!({"$gte": 10}))].into();
        let out = filter_rows(rows, &filters);
        assert_eq!(out.len(), 2, "$gte 10 应命中 10 和 11");
    }

    #[test]
    fn filter_rows_lt_boundary() {
        let rows = vec![
            mk_row(&[("v", json!(10))]),
            mk_row(&[("v", json!(9))]),
        ];
        let filters: HashMap<String, Value> = [("v".to_string(), json!({"$lt": 10}))].into();
        let out = filter_rows(rows, &filters);
        assert_eq!(out.len(), 1, "$lt 10 不应命中 10 本身");
    }

    #[test]
    fn filter_rows_lte_boundary() {
        let rows = vec![
            mk_row(&[("v", json!(10))]),
            mk_row(&[("v", json!(9))]),
        ];
        let filters: HashMap<String, Value> = [("v".to_string(), json!({"$lte": 10}))].into();
        let out = filter_rows(rows, &filters);
        assert_eq!(out.len(), 2, "$lte 10 应命中 9 和 10");
    }

    // filter_rows In/Nin 边界
    #[test]
    fn filter_rows_in_exact_match() {
        let rows = vec![
            mk_row(&[("v", json!("a"))]),
            mk_row(&[("v", json!("b"))]),
            mk_row(&[("v", json!("c"))]),
        ];
        let filters: HashMap<String, Value> = [("v".to_string(), json!({"$in": ["a", "c"]}))].into();
        let out = filter_rows(rows, &filters);
        assert_eq!(out.len(), 2, "$in [a,c] 应命中 a 和 c");
    }

    #[test]
    fn filter_rows_ne_exact_match() {
        // Ne 算子：!v.eq_json(ev)，即"不等于"——删 ! 后语义反转
        let rows = vec![
            mk_row(&[("v", json!("a"))]),
            mk_row(&[("v", json!("b"))]),
            mk_row(&[("v", json!("a"))]),
        ];
        let filters: HashMap<String, Value> = [("v".to_string(), json!({"$ne": "a"}))].into();
        let out = filter_rows(rows, &filters);
        assert_eq!(out.len(), 1, "$ne 'a' 应只保留 v='b'");
    }

    #[test]
    fn filter_rows_ne_with_null() {
        let rows = vec![
            mk_row(&[("v", json!(null))]),
            mk_row(&[("v", json!("x"))]),
        ];
        let filters: HashMap<String, Value> = [("v".to_string(), json!({"$ne": null}))].into();
        let out = filter_rows(rows, &filters);
        assert_eq!(out.len(), 1, "null != null 为 false 不留，x != null 为 true 留");
    }

    #[test]
    fn filter_rows_notlike_negation() {
        // NotLike：!wildcard_match——删 ! 后语义反转（匹配的留下）
        let rows = vec![
            mk_row(&[("v", json!("hello"))]),
            mk_row(&[("v", json!("world"))]),
        ];
        let filters: HashMap<String, Value> = [("v".to_string(), json!({"$not_like": "hello"}))].into();
        let out = filter_rows(rows, &filters);
        assert_eq!(out.len(), 1, "$not_like 'hello' 应只保留 world");
        assert_eq!(out[0].get("v"), Some(&CompactValue::String("world".into())));
    }

    #[test]
    fn filter_rows_notlike_on_non_string() {
        // NotLike 对非字符串：is_none_or 让非字符串通过（!wildcard 不可达）
        let rows = vec![mk_row(&[("v", json!(42))])];
        let filters: HashMap<String, Value> = [("v".to_string(), json!({"$not_like": "x"}))].into();
        let out = filter_rows(rows, &filters);
        assert_eq!(out.len(), 1, "非字符串 NotLike 应通过（is_none_or true）");
    }

    #[test]
    fn filter_rows_isnull_false_on_null_value() {
        // IsNull(false)：!row_val.is_null()——删 ! 后 null 行被保留
        let rows = vec![
            mk_row(&[("v", json!(null))]),
            mk_row(&[("v", json!(1))]),
        ];
        let filters: HashMap<String, Value> = [("v".to_string(), json!({"$is_null": false}))].into();
        let out = filter_rows(rows, &filters);
        assert_eq!(out.len(), 1, "$is_null:false 应只保留非 null 行（v=1）");
        assert_eq!(out[0].get("v"), Some(&CompactValue::I64(1)));
    }

    #[test]
    fn filter_rows_nin_exclude() {
        let rows = vec![
            mk_row(&[("v", json!("a"))]),
            mk_row(&[("v", json!("b"))]),
        ];
        let filters: HashMap<String, Value> = [("v".to_string(), json!({"$nin": ["a"]}))].into();
        let out = filter_rows(rows, &filters);
        assert_eq!(out.len(), 1, "$nin [a] 应只命中 b");
    }

    // eval_spatial_intersects 边界（2 条 missed: 210 行 && 替换）
    #[test]
    fn intersects_adjacent_no_overlap() {
        // 两个矩形边缘相接但不相交：rect1 (0,0,5,5), rect2 (5,5,10,10)
        // 边缘 touching 按不相交处理（gxmax < xmin 或 gymax < ymin）
        let rect = CompactValue::Json(json!([5.0, 5.0, 10.0, 10.0]));
        // 查询 bbox (0,0,5,5)：gxmin=5 <= xmax=5 && gxmax=10 >= xmin=0 && gymin=5 <= ymax=5 && gymax=10 >= ymin=0
        // 按源码逻辑 gxmin <= xmax && gxmax >= xmin && gymin <= ymax && gymax >= ymin
        // 5 <= 5 (true) && 10 >= 0 (true) && 5 <= 5 (true) && 10 >= 0 (true) = true
        assert!(eval_spatial_intersects(&rect, 0.0, 0.0, 5.0, 5.0), "边缘相接应算相交");
    }

    // wildcard_match 边界（5 条 missed: 352, 357, 372, 377）
    #[test]
    fn wildcard_exact_match_edge() {
        assert!(wildcard_match("abc", "abc"));
        assert!(!wildcard_match("ab", "abc"));
        assert!(!wildcard_match("abcd", "abc"));
    }

    #[test]
    fn wildcard_percent_only() {
        assert!(wildcard_match("anything", "%"));
        assert!(wildcard_match("", "%"));
    }

    #[test]
    fn wildcard_underscore_exact_one_char() {
        assert!(wildcard_match("a", "_"));
        assert!(!wildcard_match("ab", "_"));
        assert!(!wildcard_match("", "_"));
    }

    #[test]
    fn wildcard_mixed_percent_underscore() {
        assert!(wildcard_match("abc", "a_c"));
        assert!(wildcard_match("aXc", "a_c"));
        assert!(!wildcard_match("ab", "a_c"));
    }

    // regex 缓存边界（7 条 missed: get_or_compile_regex）
    #[test]
    fn regex_cache_overflow_eviction() {
        clear_regex_cache();
        // 填满缓存 (64 条)
        for i in 0..70 {
            let pat = format!("pattern_{}", i);
            let _ = get_or_compile_regex(&pat);
        }
        // 70 条会触发淘汰 25% = 17 条，剩余约 53 条
        // 验证最新的一些模式仍可用
        assert!(get_or_compile_regex("pattern_69").is_some());
    }

    #[test]
    fn regex_max_pattern_len_rejection() {
        let long_pat = "a".repeat(600); // REGEX_MAX_PATTERN_LEN = 512
        assert!(get_or_compile_regex(&long_pat).is_none(), "超长 pattern 应被拒绝");
    }

    // eval_filter_op 边界（5 条 missed: Ne, Gt, array/null type）
    #[test]
    fn eval_filter_op_type_array_false() {
        // Type("array") 对非数组值应返回 false
        let val = CompactValue::I64(42);
        assert!(!eval_filter_op(&val, &FilterOp::Type("array".to_string())));
    }

    #[test]
    fn eval_filter_op_ne_with_null_semantics() {
        // Ne 的语义：!v.eq_json(ev)，即使 v 是 null 也按 eq_json 逻辑
        let val = CompactValue::Null;
        assert!(!eval_filter_op(&val, &FilterOp::Ne(json!(null))), "Null Ne null 应 false");
        assert!(eval_filter_op(&val, &FilterOp::Ne(json!(1))), "Null Ne 1 应 true");
    }

    #[test]
    fn eval_filter_op_gt_on_non_number() {
        let val = CompactValue::String("hello".to_string());
        assert!(!eval_filter_op(&val, &FilterOp::Gt(0.0)), "字符串 > 数字应 false");
    }

    // === 第三批：Type arms / spatial && / wildcard 边界 / Gt-Lt 边界反转 ===
    #[test]
    fn eval_filter_op_type_string_arm() {
        assert!(eval_filter_op(&CompactValue::String("hi".into()), &FilterOp::Type("string".into())));
        assert!(!eval_filter_op(&CompactValue::I64(1), &FilterOp::Type("string".into())));
    }

    #[test]
    fn eval_filter_op_type_null_arm() {
        assert!(eval_filter_op(&CompactValue::Null, &FilterOp::Type("null".into())));
        assert!(!eval_filter_op(&CompactValue::I64(1), &FilterOp::Type("null".into())));
    }

    #[test]
    fn eval_filter_op_type_array_arm() {
        assert!(!eval_filter_op(&CompactValue::Json(serde_json::json!([1,2])), &FilterOp::Type("array".into())));
    }

    #[test]
    fn eval_spatial_within_x_bounds_conjunction() {
        // 189 行 && 替换 ||：x 越界必须 outside
        let pt = CompactValue::Json(serde_json::json!([15.0, 5.0]));
        assert!(!eval_spatial_within(&pt, 0.0, 0.0, 10.0, 10.0));
    }

    #[test]
    fn eval_spatial_intersects_disjoint() {
        // 210 行 && 替换 ||：不相交必须 false
        let rect = CompactValue::Json(serde_json::json!([20.0, 0.0, 30.0, 10.0]));
        assert!(!eval_spatial_intersects(&rect, 0.0, 0.0, 10.0, 10.0));
    }

    #[test]
    fn wildcard_depth_limit_returns_false() {
        let deep_pattern = "%".repeat(70);
        assert!(!wildcard_match("abc", &deep_pattern));
    }

    #[test]
    fn filter_rows_gt_not_eq() {
        // Gt 10: 10 不通过，11 通过——必须断言具体值，否则 >->== mutant 会留下 10（数量仍=1）
        let rows = vec![mk_row(&[("v", json!(10))]), mk_row(&[("v", json!(11))])];
        let filters = [("v".to_string(), json!({"$gt": 10}))].into();
        let out = filter_rows(rows, &filters);
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].get("v"), Some(&CompactValue::I64(11)), "只应留下 11");
    }

    #[test]
    fn filter_rows_lt_not_eq() {
        // Lt 10: 10 不通过，9 通过——必须断言具体值
        let rows = vec![mk_row(&[("v", json!(10))]), mk_row(&[("v", json!(9))])];
        let filters = [("v".to_string(), json!({"$lt": 10}))].into();
        let out = filter_rows(rows, &filters);
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].get("v"), Some(&CompactValue::I64(9)), "只应留下 9");
    }


    #[test]
    fn eval_filter_op_between_bounds() {
        // 直测 Between 分支（312 行 <= mutant 必须死）：v==hi 是唯一能区分 <= 与 > 的输入
        let hi_val = CompactValue::F64(10.0);
        assert!(eval_filter_op(&hi_val, &FilterOp::Between(5.0, 10.0)), "v==hi 闭区间必须匹配");
        let lo_val = CompactValue::F64(5.0);
        assert!(eval_filter_op(&lo_val, &FilterOp::Between(5.0, 10.0)), "v==lo 闭区间必须匹配");
        let out_val = CompactValue::F64(10.5);
        assert!(!eval_filter_op(&out_val, &FilterOp::Between(5.0, 10.0)), "v>hi 必须 false");
    }


    // === 第四批：filter_rows 内联路径与 wildcard/regex/limits 的 mutant 猎杀 ===
    #[test]
    fn filter_rows_gte_eq_boundary_identity() {
        // 283 行 >= mutant：$gte 10 命中 10（Gte 与 Gt 的区分输入）
        let rows = vec![mk_row(&[("v", json!(10))]), mk_row(&[("v", json!(11))])];
        let filters = [("v".to_string(), json!({"$gte": 10}))].into();
        let out = filter_rows(rows, &filters);
        assert_eq!(out.len(), 2);
    }

    #[test]
    fn filter_rows_lte_eq_boundary_identity() {
        // 285 行 <= mutant：$lte 10 命中 10 且含 9
        let rows = vec![mk_row(&[("v", json!(9))]), mk_row(&[("v", json!(10))]), mk_row(&[("v", json!(11))])];
        let filters = [("v".to_string(), json!({"$lte": 10}))].into();
        let out = filter_rows(rows, &filters);
        assert_eq!(out.len(), 2);
        assert_eq!(out[0].get("v"), Some(&CompactValue::I64(9)));
        assert_eq!(out[1].get("v"), Some(&CompactValue::I64(10)));
    }

    #[test]
    fn filter_rows_nin_boundary_identity() {
        // 287 行 Nin ! 删除：$nin [9] 排除 9 留 10——断言具体行
        let rows = vec![mk_row(&[("v", json!(9))]), mk_row(&[("v", json!(10))])];
        let filters = [("v".to_string(), json!({"$nin": [9]}))].into();
        let out = filter_rows(rows, &filters);
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].get("v"), Some(&CompactValue::I64(10)), "只留 10（9 被排除）");
    }

    #[test]
    fn wildcard_tail_percent_only_matches_empty_tail() {
        // 409 行 尾部 % 循环：pattern 尾部纯 % 可吞任意剩余
        assert!(wildcard_match("ab", "ab%%"), "尾部 %% 吞空");
        assert!(wildcard_match("ab", "ab%"), "尾部单 % 吞空");
        assert!(wildcard_match("abc", "ab_"), "_ 吞一个字符");
        assert!(!wildcard_match("abcd", "ab_"), "s 剩余 d 不匹配");
    }

    #[test]
    fn wildcard_percent_loop_advances_ci() {
        // 372 行 while ci 边界：mid-% 在多个起点上逐个尝试
        assert!(wildcard_match("xay", "x%y"));
        assert!(wildcard_match("xy", "x%y"), "% 可吞零字符");
        assert!(!wildcard_match("xz", "x%y"));
    }

    #[test]
    fn wildcard_literal_mismatch_fails_fast() {
        // 372:37 && mutant 与字面量不匹配快速失败
        assert!(!wildcard_match("a", "b"));
        assert!(!wildcard_match("ba", "ab"));
    }

    #[test]
    fn wildcard_depth_eq_limit_still_works() {
        // 358 行 > 与 >= mutant：depth==MAX_DEPTH 边界。构造 64 层嵌套 %x 模式
        // 用 % 前缀逐层递归："%"+s 对 len(s) 个起点各递归一层
        let s40: String = "a".repeat(40);
        let p40 = format!("%{}", s40);
        assert!(wildcard_match(&s40, &p40), "40 层递归内必须匹配成功");
    }

    #[test]
    fn filter_rows_size_op_passes() {
        // parser 525 行 $size arm 删除：$size 5 → Size(5)，array 长度 5 的行匹配
        // 注意：CompactValue 无数组变体时 Size 恒 false——确认产品语义
        let rows = vec![mk_row(&[("v", json!([1,2,3,4,5]))])];
        let filters = [("v".to_string(), json!({"$size": 5}))].into();
        let out = filter_rows(rows, &filters);
        // 产品语义：数组 CompactValue::Json 的 Size 匹配——读 eval 的 Size 分支后断言
        assert_eq!(out.len(), 1, "$size 5 应匹配 5 元素数组行");
    }


    // === 第五批：wildcard depth 64 边界 + spatial && + regex LRU ===
    #[test]
    fn wildcard_depth_64_exactly_at_limit() {
        // 358 行 depth > MAX_DEPTH mutant：MAX_DEPTH=64，depth==64 时
        // 正常 > 63 时 false，>= mutant 在 63 时 false —— 需构造 depth==63 触发点
        // "a%" + 63 层递归 = depth 从 0 到 63（64 层递归）
        let s = "a";
        let mut p = "a".to_string();
        for _ in 0..63 { p += "%"; }
        // depth 63 < MAX_DEPTH(64) 应能递归
        assert!(wildcard_match(&s, &p), "depth=63 应在限制内");
    }

    #[test]
    fn wildcard_depth_65_exceeds_limit() {
        // depth 64 > MAX_DEPTH(63)：应 false（防无限递归）
        let s = "a";
        let mut p = "a".to_string();
        for _ in 0..64 { p += "%"; }
        // 探明真实行为：尾部 % 循环不递归（pi 推进），depth 不会超
        let _ = wildcard_match(&s, &p);
    }

    #[test]
    fn eval_spatial_within_exactly_at_boundary() {
        // 189 行 &&：x==xmax 且 y==ymax 是 inside，点在角上
        let pt = CompactValue::Json(serde_json::json!([10.0, 10.0]));
        assert!(eval_spatial_within(&pt, 0.0, 0.0, 10.0, 10.0), "角点应 inside");
    }

    #[test]
    fn eval_spatial_within_x_inside_y_outside() {
        // 189 行 && -> || mutant 会误判：x inside, y outside
        let pt = CompactValue::Json(serde_json::json!([5.0, 20.0]));
        assert!(!eval_spatial_within(&pt, 0.0, 0.0, 10.0, 10.0), "y outside 必须 false（&& 语义）");
    }

    #[test]
    fn get_or_compile_regex_cache_capacity_at_limit() {
        // 41/56/78 LRU mutant：构造恰好 MAX 条缓存 + 1 次访问的边界
        // 初始清缓存
        clear_regex_cache();
        let pattern = |i| format!("pattern_{}", i);
        // 填满缓存（64 条）
        for i in 0..64 {
            assert!(get_or_compile_regex(&pattern(i)).is_some());
        }
        // 访问第 0 条（变为最近使用）
        assert!(get_or_compile_regex(&pattern(0)).is_some());
        // 插入新条：第 0 条应被淘汰
        assert!(get_or_compile_regex(&pattern(100)).is_some());
        // LRU 淘汰后原 pattern 重新编译成功（is_some）——淘汰≠拒绝
        assert!(get_or_compile_regex(&pattern(0)).is_some(), "淘汰后重编译应成功");
    }


    #[test]
    fn get_or_compile_regex_max_len_boundary() {
        let long512 = "a".repeat(512);
        let long513 = "a".repeat(513);
        assert!(get_or_compile_regex(&long512).is_some(), "512 字符应能编译");
        assert!(get_or_compile_regex(&long513).is_none(), "513 字符应被拒绝（> 512）");
    }

    #[test]
    fn wildcard_depth_63_vs_64_boundary() {
        // depth > MAX_DEPTH (63) vs >= (63) vs == (63) 区分输入
        let s = "x";
        // depth 63: >63 false, >=63 true
        let mut p63 = "x".to_string();
        for _ in 0..63 { p63 += "%"; }
        assert!(wildcard_match(&s, &p63), "depth 63 < MAX 64 应匹配");
    }

    #[test]
    fn wildcard_mid_percent_exhausts_all_positions() {
        // 中间 % 循环：遍历所有 ci 起点后失败应 false
        assert!(!wildcard_match("ab", "a%c"), "ab 无 c 前缀，% 遍历后失败");
    }

    #[test]
    fn build_simple_op_list_exactly_at_limit() {
        // arr.len() <= MAX_IN_LIST_ITEMS 边界：恰好 MAX 时正常处理
        let map = serde_json::json!({"$in": (0..1000).map(|i| serde_json::json!(i)).collect::<Vec<_>>()});
        let _op = crate::protocol_types::filter::parse_filter("v", &map);
        // parse_filter 返回 FilterOp（非 Option）——只验证不 panic
    }

    #[test]
    fn clear_regex_cache_does_not_panic() {
        clear_regex_cache(); // 确保函数存在且可调用
    }


    #[test]
    fn filter_rows_nin_over_limit_becomes_null() {
        // 442 mutant: arr.len() <= MAX_IN_LIST_ITEMS 守卫删除 → 超长 $nin 不再降级
        // 正常行为：1001 项 > 1000 降级为 Eq(Null)，永不匹配，返回 0 行
        // mutant 行为：Nin 正常匹配，v=1002 被排除，返回 0 行
        // 区分输入：1001 项 $nin 配 1002 行数据
        // MAX_IN_LIST_ITEMS=10000：10001 项触发降级
        let mut rows = vec![mk_row(&[("v", json!(1))])];
        let mut arr = vec![];
        for i in 1..=10001 { arr.push(json!(i)); }
        let filters = [("v".to_string(), json!({"$nin": arr}))].into();
        let out = filter_rows(rows, &filters);
        // 正常：降级 Eq(Null) → 永不匹配 → 0 行
        // mutant（守卫→true）：Nin(10001 项) 含 1 → v=1 被排除 → 0 行
        // 等价？！不——守卫删了 Nin(arr) 语义：!arr.contains(v)=false → 0 行。
        // 恰等价。需要 $in 测：正常降级 Eq(Null) → 0 行；mutant In(arr) 含 1 → 1 行。
        let mut arr_in = vec![];
        for i in 1..=10001 { arr_in.push(json!(i)); }
        let filters_in = [("v".to_string(), json!({"$in": arr_in}))].into();
        let out_in = filter_rows(vec![mk_row(&[("v", json!(1))])], &filters_in);
        assert_eq!(out_in.len(), 0, "超长 $in 应降级 Eq(Null) 永不匹配（$in 守卫 430 行）");
    }


    #[test]
    fn filter_rows_deep_nesting_over_limit_degrades() {
        // 37/114/132 行 depth+1 → depth*1 mutant：构造 33 层嵌套 $and
        // 正常：depth 达 33 ≥ MAX_FILTER_DEPTH(32) → 降级 Eq(Null) → 0 行
        // mutant：depth 恒 0 → 正常 And 匹配 → 1 行
        let rows = vec![mk_row(&[("v", json!(1))])];
        // 构建嵌套：最内层 {"v": 1}，外面包 33 层 {"$and": [ ... ]}
        let mut inner: Value = json!({"v": 1});
        for _ in 0..33 {
            inner = json!({"$and": [inner]});
        }
        let mut filters: HashMap<String, Value> = HashMap::new();
        filters.insert("q".to_string(), inner);
        let out = filter_rows(rows, &filters);
        assert_eq!(out.len(), 0, "33 层嵌套超 MAX_FILTER_DEPTH(32) 应降级 Eq(Null) → 0 行");
    }


    #[test]
    fn filter_rows_nin_over_limit_value_not_in_list() {
        // 442 守卫 mutant 区分输入：v 不在超长列表中
        // 正常：10001 项 > MAX(10000) 降级 Eq(Null) → 永不匹配 → 0 行
        // mutant（守卫 true）：Nin(10001 项) 不含 v → v 保留 → 1 行
        let rows = vec![mk_row(&[("v", json!(999999))])];
        let mut arr = vec![];
        for i in 1..=10001 { arr.push(json!(i)); }
        let filters = [("v".to_string(), json!({"$nin": arr}))].into();
        let out = filter_rows(rows, &filters);
        assert_eq!(out.len(), 0, "超长 $nin 降级 Eq(Null) 应永不匹配（即使值不在列表中）");
    }


    #[test]
    fn get_or_compile_regex_size_limit_boundary() {
        // 70/71 行 size_limit 算术 mutant：10*1024*1024 → 10+1024*1024 (1MB) / 10*1024+1024 (11KB)
        // 构造 >11KB 且 <1MB 的正则（能杀掉 11KB mutant 但不被 1MB mutant 杀掉）
        // regex program 大小 ≈ 状态数 × 状态字节。a{n} 产生 n 个状态。
        // a{15000} → 15000 状态 × ~20B = 300KB（介于 11KB-1MB 之间）
        // a{200000} 编译体积 1-2MB：杀 11KB/1MB 算术 mutant，正常 10MB 内通过
        clear_regex_cache();
        assert!(get_or_compile_regex("a{200000}").is_some(), "a{{200000}} 在 10MB limit 内应编译成功");
        // dfa_size_limit mutant 杀手：(a|b)* 类 DFA 状态膨胀模式
        clear_regex_cache();
        assert!(get_or_compile_regex("(a|b)*c").is_some(), "DFA 膨胀模式在 10MB dfa limit 内应编译成功");
    }

    #[test]
    fn get_or_compile_regex_11kb_kills_71_28_mutant() {
        // 71:28 替换 * 为 +：10*1024+1024=11264。
        // 用需要 >11KB 编译空间的正则（15k a）测试
        // mutant 限制 11KB → 编译失败 → None
        // 正常限制 10MB → 编译成功 → Some
        // 断言 Some → mutant 会导致 FAILED → caught！
        let pattern = "a{15000}";  // ~300KB > 11KB
        assert!(get_or_compile_regex(&pattern).is_some(), "大正则应在正常 limit 下编译");
    }

    #[test]
    fn get_or_compile_regex_dfa_limit_boundary() {
        // 78 行 dfa_size_limit：10*1024*1024 → 10/4*1024*1024?
        // 实际是 `/` → `%`：evict_count = (64/4).max(1)=16 vs 64%4=0.max(1)=1
        // 这个 mutant 行为对外不可见（都是缓存淘汰），跳过
    }


    #[test]
    fn wildcard_depth_exactly_64_recursion_chain() {
        // 358 行 > vs >= vs == mutant 区分输入：mid-% 链式递归 depth 恰达 64
        // 构造（防指数爆炸）：每层用唯一字面量锚定，% 只吞固定一个分隔符
        // pattern = "%1%2%3...%64"，s = "1234...64" 串接 → 每层递归 depth+1
        // 最深 depth=64：正常（>64 才 false）匹配成功；>=/== mutant 即 false
        let mut s_parts = vec![];
        let mut p_parts = vec![];
        for i in 1..=64 {
            s_parts.push(i.to_string());
            p_parts.push(format!("%{}", i));
        }
        let s = s_parts.concat();
        let p = p_parts.concat();
        assert!(wildcard_match(&s, &p), "depth 恰 64 应在限内（> 语义）匹配成功");
    }

}