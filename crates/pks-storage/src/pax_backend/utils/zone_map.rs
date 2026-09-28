//! Zone Map 计算与块级裁剪

use crate::columnar_store::ColumnValue;
use crate::pax_backend::pax_blocks::PaxBlock;
use crate::zone_map::ZoneMap;
use rustc_hash::FxHashMap;
use serde_json::Value;
use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};

use super::type_convert::json_to_column_value;

/// zone_map 裁剪仪表（BATCH-15-1 补度量：跳过多少块 / 检查多少块）
static ZONE_MAP_SKIPPED: AtomicU64 = AtomicU64::new(0);
static ZONE_MAP_CHECKED: AtomicU64 = AtomicU64::new(0);

/// 快照：(checked, skipped)
pub fn zone_map_snapshot() -> (u64, u64) {
    (
        ZONE_MAP_CHECKED.load(Ordering::Relaxed),
        ZONE_MAP_SKIPPED.load(Ordering::Relaxed),
    )
}

/// RangeHint 剪枝路径计数（BATCH-15 七期）：与 block_may_match 的
/// checked/skipped 口径对齐，bench 可量化 plan30 剪枝率。
pub fn zone_map_record_check() {
    ZONE_MAP_CHECKED.fetch_add(1, Ordering::Relaxed);
}

pub fn zone_map_record_skip() {
    ZONE_MAP_SKIPPED.fetch_add(1, Ordering::Relaxed);
}

/// 重置计数器（测试/基准起跑前调用，避免跨轮污染）。
pub fn zone_map_reset() {
    ZONE_MAP_CHECKED.store(0, Ordering::Relaxed);
    ZONE_MAP_SKIPPED.store(0, Ordering::Relaxed);
}

/// 计算列的 zone_map
pub fn compute_zone_map(data: &[ColumnValue]) -> ZoneMap {
    let mut min: Option<ColumnValue> = None;
    let mut max: Option<ColumnValue> = None;
    let mut null_count = 0;
    let mut seen = std::collections::HashSet::new();
    let mut family: Option<u8> = None;
    let mut mixed_family = false;

    for v in data {
        if v.is_null() {
            null_count += 1;
            continue;
        }

        seen.insert(format!("{:?}", v));
        let current_family = value_family(v);
        if family.is_some_and(|f| f != current_family) {
            mixed_family = true;
        }
        family.get_or_insert(current_family);

        let cur_min = min.take();
        let cur_max = max.take();

        match (cur_min, cur_max, v) {
            (None, None, _) => {
                min = Some(v.clone());
                max = Some(v.clone());
            }
            (Some(ColumnValue::I64(m)), Some(ColumnValue::I64(mx)), ColumnValue::I64(val)) => {
                min = Some(ColumnValue::I64(m.min(*val)));
                max = Some(ColumnValue::I64(mx.max(*val)));
            }
            (Some(ColumnValue::F64(m)), Some(ColumnValue::F64(mx)), ColumnValue::F64(val)) => {
                min = Some(ColumnValue::F64(m.min(*val)));
                max = Some(ColumnValue::F64(mx.max(*val)));
            }
            (Some(ColumnValue::Str(m)), Some(ColumnValue::Str(mx)), ColumnValue::Str(val)) => {
                min = Some(if val.as_str() < m.as_str() {
                    v.clone()
                } else {
                    ColumnValue::Str(m)
                });
                max = Some(if val.as_str() > mx.as_str() {
                    v.clone()
                } else {
                    ColumnValue::Str(mx)
                });
            }
            (prev_min, prev_max, _) => {
                min = prev_min;
                max = prev_max;
            }
        }
    }

    if mixed_family {
        return ZoneMap {
            min: ColumnValue::Null,
            max: ColumnValue::Null,
            null_count,
            distinct_count: seen.len(),
        };
    }

    ZoneMap {
        min: min.unwrap_or(ColumnValue::Null),
        max: max.unwrap_or(ColumnValue::Null),
        null_count,
        distinct_count: seen.len(),
    }
}

fn value_family(v: &ColumnValue) -> u8 {
    match v {
        ColumnValue::I64(_) => 1,
        ColumnValue::F64(_) => 2,
        ColumnValue::Str(_) => 3,
        ColumnValue::Bool(_) => 4,
        ColumnValue::Null => 0,
        _ => 5,
    }
}

/// 块级 zone_map 裁剪
pub fn block_may_match(
    block: &PaxBlock,
    filters: &HashMap<String, Value>,
    field_index: &FxHashMap<String, usize>,
) -> bool {
    ZONE_MAP_CHECKED.fetch_add(1, Ordering::Relaxed);
    for (field_name, filter_value) in filters {
        if let Some(&col_idx) = field_index.get(field_name)
            && col_idx < block.columns.len()
            && let Some(ref zm) = block.columns[col_idx].zone_map
        {
            // 值形态分派：等值字面量直接判；`$in` 对象（身份组注入的
            // `{"_pks_owner": {"$in": [...]}}`）逐元素判——任一元素可能命中
            // 则整块保留（OR 语义，与 FilterOp::In 求值一致）；未知对象
            // 算子保守放行（may_contain 假阴性=误剪数据，不可接受）。
            if !value_may_match(zm, filter_value) {
                ZONE_MAP_SKIPPED.fetch_add(1, Ordering::Relaxed);
                return false;
            }
        }
    }
    true
}

// ============================================================================
// plan30：列扫（scan_columns_pruned）的块级 RangeHint 剪枝
// ============================================================================

/// 单列 zone map 与 RangeHint 求交判定：交空 → false（可跳块）。
///
/// 类型语义（拿不准一律 true 放行——保守多扫不算错，漏扫才是错）：
/// - I64 族 zone × I64/F64 hint：数值比（F64 hint 会失真的大整数保守放行）
/// - Decimal128 zone × Decimal128 hint：rescale 到同一 scale 后 i128 精确比（禁 f64）
/// - Str zone × Str hint：UTF-8 字典序（`YYYY-MM-DD` 定长格式字典序 = 时间序）
/// - 跨族（数值 zone × Str hint 等）：true 放行
/// - Exclusive 端点：交恰为端点单值时视为空（[a,a] ∩ (a,∞) = ∅）
pub fn zone_overlaps_hint(zm: &ZoneMap, hint: &pks_common::storage_backend::RangeHint) -> bool {
    // 下界：块内最大值须 >= low（Exclusive 时须 > low）
    if let Some(low) = &hint.low
        && !bound_satisfied(&zm.max, low, true)
    {
        return false;
    }
    // 上界：块内最小值须 <= high（Exclusive 时须 < high）
    if let Some(high) = &hint.high
        && !bound_satisfied(&zm.min, high, false)
    {
        return false;
    }
    true
}

/// 区间端点判定：`zone_v` 是块的 max（is_low=true 判 `zone_v OP low`）或 min
/// （is_low=false 判 `zone_v OP high`）。OP = >=（Inclusive）/ >（Exclusive）。
// 双向端点 × 含/不含 × 数值/字符串三轴枚举是判定矩阵本体，拆分散射矩阵行
#[allow(clippy::cognitive_complexity)]
fn bound_satisfied(
    zone_v: &ColumnValue,
    bound: &pks_common::storage_backend::RangeBound,
    is_low: bool,
) -> bool {
    use pks_common::storage_backend::{NumericOrStr, RangeBound};

    // 低界：需 block_max >= low（含）或 > low（不含）；高界：需 block_min <= high 或 < high
    let ord_pass = |ord: std::cmp::Ordering, inclusive: bool| -> bool {
        match (is_low, inclusive) {
            (true, true) => ord != std::cmp::Ordering::Less,
            (true, false) => ord == std::cmp::Ordering::Greater,
            (false, true) => ord != std::cmp::Ordering::Greater,
            (false, false) => ord == std::cmp::Ordering::Less,
        }
    };

    match (zone_v, bound) {
        // ── Decimal × Decimal：rescale 归一后 i128 精确比 ──
        (
            ColumnValue::Decimal128(zv, zscale),
            RangeBound::Inclusive(NumericOrStr::Decimal128(hv, hscale))
            | RangeBound::Exclusive(NumericOrStr::Decimal128(hv, hscale)),
        ) => {
            let inclusive = matches!(bound, RangeBound::Inclusive(_));
            // 双向归一到较大 scale（截断只发生在缩 scale 侧，比较语义不变）
            let target = (*zscale).max(*hscale);
            match (
                pks_common::decimal::rescale_i128(*zv, *zscale, target),
                pks_common::decimal::rescale_i128(*hv, *hscale, target),
            ) {
                (Some(z), Some(h)) => ord_pass(z.cmp(&h), inclusive),
                // 溢出（38 位极限附近）拿不准 → 放行
                (None, _) | (_, None) => true,
            }
        }
        // ── Str × Str：UTF-8 字典序（compare_values 同语义）──
        (
            ColumnValue::Str(zs),
            RangeBound::Inclusive(NumericOrStr::Str(hs))
            | RangeBound::Exclusive(NumericOrStr::Str(hs)),
        ) => {
            let inclusive = matches!(bound, RangeBound::Inclusive(_));
            ord_pass(zs.as_str().cmp(hs.as_str()), inclusive)
        }
        // ── I64 族 × I64/F64 hint：转 i128 消除符号位陷阱后精确比 ──
        (z, RangeBound::Inclusive(NumericOrStr::I64(h)))
        | (z, RangeBound::Exclusive(NumericOrStr::I64(h))) => {
            let inclusive = matches!(bound, RangeBound::Inclusive(_));
            match signed_int_of(z) {
                Some(zi) => ord_pass(zi.cmp(&(*h as i128)), inclusive),
                None => true,
            }
        }
        (z, RangeBound::Inclusive(NumericOrStr::U64(h)))
        | (z, RangeBound::Exclusive(NumericOrStr::U64(h))) => {
            let inclusive = matches!(bound, RangeBound::Inclusive(_));
            match signed_int_of(z) {
                Some(zi) => ord_pass(zi.cmp(&(*h as i128)), inclusive),
                None => true,
            }
        }
        // F64 hint：只有 F64 zone 精确可比；整数 zone 转 f64 在 2^53 以上失真 → 放行
        (ColumnValue::F64(zf), RangeBound::Inclusive(NumericOrStr::F64(hf)))
        | (ColumnValue::F64(zf), RangeBound::Exclusive(NumericOrStr::F64(hf))) => {
            let inclusive = matches!(bound, RangeBound::Inclusive(_));
            match zf.partial_cmp(hf) {
                Some(ord) => ord_pass(ord, inclusive),
                // NaN 拿不准 → 放行（与 may_contain 的 BUG-13 对策一致）
                None => true,
            }
        }
        // 跨族/未覆盖组合：保守放行
        _ => true,
    }
}

/// 有符号整数族 zone 值 → i128（I4~I64/Date/Time/Timestamp；U64 > i64::MAX 拒判）。
fn signed_int_of(v: &ColumnValue) -> Option<i128> {
    match v {
        ColumnValue::I4(x) => Some(*x as i128),
        ColumnValue::I8(x) => Some(*x as i128),
        ColumnValue::I16(x) => Some(*x as i128),
        ColumnValue::I32(x) => Some(*x as i128),
        ColumnValue::I64(x) => Some(*x as i128),
        ColumnValue::Date(x) => Some(*x as i128),
        ColumnValue::Time(x) => Some(*x as i128),
        ColumnValue::Timestamp(x) => Some(*x as i128),
        ColumnValue::U64(x) if *x <= i64::MAX as u64 => Some(*x as i128),
        _ => None,
    }
}

/// 单个 filter 值（等值字面量或 `$in`/范围对象）对 zone map 的可能命中判定。
fn value_may_match(zm: &crate::zone_map::ZoneMap, filter_value: &Value) -> bool {
    match filter_value {
        Value::Object(obj) => match obj.get("$in") {
            Some(Value::Array(arr)) => {
                if arr.is_empty() {
                    // 空 $in 恒不命中（与 FilterOp 求值一致）——可安全剪块。
                    return false;
                }
                arr.iter().any(|v| zm.may_contain(&json_to_column_value(v)))
            }
            // plan30 G5：范围算子对象（`{"$gte": a, "$lt": b}` 等）→ 逐算子
            // 构造单侧 RangeHint 判 zone_overlaps_hint，AND 语义全过才保留
            // （与合并双界判等价，且免同侧合并的方向问题）。此前对范围对象
            // 恒放行——DSQP 范围查询完全不剪块。数值/字符串界；Decimal
            // 字符串形态 vs Decimal128 zone 跨族 → bound_satisfied 保守放行。
            // $ne/$like/未知算子或不可归值：整对象保守放行。
            _ => {
                let mut any_range = false;
                for (op, v) in obj {
                    let bound = json_bound(v);
                    let hint = pks_common::storage_backend::RangeHint {
                        low: None,
                        high: None,
                    };
                    let (hint, ok) = match (op.as_str(), bound) {
                        ("$gte", Some(b)) => (
                            pks_common::storage_backend::RangeHint {
                                low: Some(pks_common::storage_backend::RangeBound::Inclusive(b)),
                                high: None,
                            },
                            true,
                        ),
                        ("$gt", Some(b)) => (
                            pks_common::storage_backend::RangeHint {
                                low: Some(pks_common::storage_backend::RangeBound::Exclusive(b)),
                                high: None,
                            },
                            true,
                        ),
                        ("$lte", Some(b)) => (
                            pks_common::storage_backend::RangeHint {
                                low: None,
                                high: Some(pks_common::storage_backend::RangeBound::Inclusive(b)),
                            },
                            true,
                        ),
                        ("$lt", Some(b)) => (
                            pks_common::storage_backend::RangeHint {
                                low: None,
                                high: Some(pks_common::storage_backend::RangeBound::Exclusive(b)),
                            },
                            true,
                        ),
                        // 未知算子（$ne/$like/…）或不可归值：整对象保守放行
                        _ => (hint, false),
                    };
                    if !ok {
                        return true;
                    }
                    any_range = true;
                    // AND 语义：任一算子交空 → 整块剪掉
                    if !zone_overlaps_hint(zm, &hint) {
                        return false;
                    }
                }
                let _ = any_range; // 空对象自然落到 true（无算子 = 无剪枝依据）
                true
            }
        },
        other => zm.may_contain(&json_to_column_value(other)),
    }
}

/// JSON 值 → RangeBound 承载值（数值/字符串；其它形态 None = 不产界）。
fn json_bound(v: &Value) -> Option<pks_common::storage_backend::NumericOrStr> {
    use pks_common::storage_backend::NumericOrStr;
    match v {
        Value::Number(n) => {
            if let Some(i) = n.as_i64() {
                Some(NumericOrStr::I64(i))
            } else {
                n.as_f64().map(NumericOrStr::F64)
            }
        }
        Value::String(s) => Some(NumericOrStr::Str(s.clone())),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::columnar_store::ColumnValue;

    /// 构造只有一个字符串列（带 zone map）的块 + 字段索引。
    fn block_with_owner_zone(min: &str, max: &str) -> (PaxBlock, FxHashMap<String, usize>) {
        let mut block = PaxBlock::new(1);
        block.columns[0].zone_map = Some(crate::zone_map::ZoneMap {
            min: ColumnValue::Str(min.into()),
            max: ColumnValue::Str(max.into()),
            null_count: 0,
            distinct_count: 2,
        });
        let mut idx = FxHashMap::default();
        idx.insert("_pks_owner".to_string(), 0);
        (block, idx)
    }

    fn in_filter(values: &[&str]) -> HashMap<String, Value> {
        HashMap::from([(
            "_pks_owner".to_string(),
            serde_json::json!({ "$in": values }),
        )])
    }

    /// 身份组 $in：组内任一 owner 值落在块区间 → 块保留（OR 语义）。
    #[test]
    fn in_filter_keeps_block_when_any_member_in_zone() {
        let (block, idx) = block_with_owner_zone("t1:alice", "t1:carol");
        // bob 在 [alice, carol] 内；mallory 在外——任一命中即保留。
        let filters = in_filter(&["t1:bob", "t1:mallory"]);
        assert!(block_may_match(&block, &filters, &idx));
    }

    /// 身份组 $in：全部成员都在块区间外 → 剪块。
    #[test]
    fn in_filter_prunes_block_when_all_members_outside_zone() {
        let (block, idx) = block_with_owner_zone("t1:alice", "t1:carol");
        let filters = in_filter(&["t2:dave", "t2:erin"]);
        assert!(
            !block_may_match(&block, &filters, &idx),
            "全组不在区间应剪块"
        );
    }

    /// 空 $in：恒不命中 → 剪块（与 FilterOp::In([]) 求值一致，无误剪风险）。
    #[test]
    fn empty_in_filter_prunes_block() {
        let (block, idx) = block_with_owner_zone("t1:alice", "t1:carol");
        let filters = in_filter(&[]);
        assert!(!block_may_match(&block, &filters, &idx));
    }

    /// 未知对象算子（$ne/$like/…）→ 保守放行（zone map 语义复杂，宁可多扫不误剪）。
    /// plan30 G5 起 $gte/$gt/$lte/$lt 是已知范围算子，Str zone 字典序精确剪枝
    /// ——与过滤权威 eval_filter_op 一致（字符串行数值比较 as_f64 恒 None→false，
    /// 全块零命中），剪块零误删，不再保守放行。
    #[test]
    fn other_object_op_stays_conservative() {
        let (block, idx) = block_with_owner_zone("t1:alice", "t1:carol");
        let filters = HashMap::from([(
            "_pks_owner".to_string(),
            serde_json::json!({ "$ne": "t1:zzz" }),
        )]);
        assert!(
            block_may_match(&block, &filters, &idx),
            "未知算子必须保守放行"
        );
        // plan30 G5：$gte 范围算子精确剪枝——块 max "t1:carol" < "t1:zzz" 交空
        let filters = HashMap::from([(
            "_pks_owner".to_string(),
            serde_json::json!({ "$gte": "t1:zzz" }),
        )]);
        assert!(
            !block_may_match(&block, &filters, &idx),
            "范围算子交空应剪块（字符串行数值比较恒不中，剪块零误删）"
        );
    }

    /// 等值字符串（v1 单 owner 语义）：区间外 → 剪块（字符串剪枝修复的回归锚）。
    #[test]
    fn eq_string_outside_zone_prunes_block() {
        let (block, idx) = block_with_owner_zone("t1:alice", "t1:carol");
        let filters = HashMap::from([("_pks_owner".to_string(), serde_json::json!("t9:x"))]);
        assert!(!block_may_match(&block, &filters, &idx), "区间外等值应剪块");
        let filters = HashMap::from([("_pks_owner".to_string(), serde_json::json!("t1:bob"))]);
        assert!(block_may_match(&block, &filters, &idx));
    }
}

#[cfg(test)]
mod overlap_hint_boundary_tests {
    use super::*;
    use pks_common::storage_backend::{NumericOrStr, RangeBound, RangeHint};

    fn zm_i64(lo: i64, hi: i64) -> ZoneMap {
        ZoneMap {
            min: ColumnValue::I64(lo),
            max: ColumnValue::I64(hi),
            null_count: 0,
            distinct_count: 0,
        }
    }

    fn hint(lo: Option<(bool, i64)>, hi: Option<(bool, i64)>) -> RangeHint {
        let b = |v: (bool, i64)| {
            if v.0 {
                RangeBound::Inclusive(NumericOrStr::I64(v.1))
            } else {
                RangeBound::Exclusive(NumericOrStr::I64(v.1))
            }
        };
        RangeHint {
            low: lo.map(b),
            high: hi.map(b),
        }
    }

    /// BATCH-15 七期反向锚（bench Q1 1172/1172 全剪疑点）：块 [10900,11100] 对
    /// ">= 1999-01-01 且 < 2100-01-01"（日序数全域）**必须交非空**——高命中
    /// 窗口剪光 = 数据丢失（聚合恒返 1 行会掩盖）。
    #[test]
    fn wide_window_overlaps_all_blocks() {
        let h = hint(Some((true, 10957)), Some((false, 40_000)));
        assert!(
            zone_overlaps_hint(&zm_i64(10_900, 11_100), &h),
            "全域窗口必须命中低块"
        );
        assert!(
            zone_overlaps_hint(&zm_i64(39_000, 41_000), &h),
            "全域窗口必须命中高块"
        );
    }

    /// Q1 形态：`<= '1998-09-02'`（日序数 ~10867）——块 [10900,11100] 的
    /// min(10900) > 10867 → **交空可剪**（这不是误剪！块内无一行命中）。
    /// 若 bench 显示 Q1 全剪而 sum 正确，说明 bench 数据集日期域本就
    /// > 10867，剪的确实是无关块——正确性保住，这是行为对账不是缺陷。
    #[test]
    fn q1_shipdate_window_cuts_only_high_blocks() {
        // Q1 谓词 <= 10867：低块 [10900,11100] 应剪（min 已超上界）
        let h = hint(None, Some((true, 10_867)));
        assert!(
            !zone_overlaps_hint(&zm_i64(10_900, 11_100), &h),
            "min>上界 必须判交空"
        );
        // 高块 [10500,10700] 应保留（max=10700 <= 10867 在界内）
        assert!(
            zone_overlaps_hint(&zm_i64(10_500, 10_700), &h),
            "max<=上界 必须保留"
        );
    }

    /// 邻界不误剪：块 [100,200] vs ">= 200"（Inclusive）——交点恰在端点，保留。
    #[test]
    fn touching_boundary_inclusive_keeps_block() {
        let h = hint(Some((true, 200)), None);
        assert!(zone_overlaps_hint(&zm_i64(100, 200), &h));
    }

    /// TPC-H Q1 场景终极对账（2026-09-22 bench 1172/1172 全剪疑点）：
    /// 数据域 1992..1997（日序数 8401..10666），谓词 `<= 1998-09-02`（10867）。
    /// 全部块 max(≈10666) <= 10867 → 全部应**保留**。若本断言失败，
    /// "Q1 全剪"即误剪实锤（聚合 sum 会静默丢数据）；若通过，则全剪另有原因
    /// （如 zone map 值域异常/列索引错位——需查写侧）。
    #[test]
    fn tpch_q1_scenario_must_not_cut() {
        let h = hint(None, Some((true, 10_867)));
        // 数据域典型块：1992-01-01≈8401 .. 1997-12-31≈10666
        assert!(
            zone_overlaps_hint(&zm_i64(8_401, 8_800), &h),
            "1992 块必须保留"
        );
        assert!(
            zone_overlaps_hint(&zm_i64(10_600, 10_666), &h),
            "1997 尾块必须保留"
        );
    }

    /// 邻界 Exclusive：块 [100,200] vs "> 200"——交空（块内最大 200 不 > 200）。
    #[test]
    fn touching_boundary_exclusive_cuts_block() {
        let h = hint(Some((false, 200)), None);
        assert!(!zone_overlaps_hint(&zm_i64(100, 200), &h));
    }
}
