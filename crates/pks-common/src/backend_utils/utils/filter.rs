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
            "string" => v.as_str().is_some(),
            "number" => v.as_f64().is_some(),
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
}
