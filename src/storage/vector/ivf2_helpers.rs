//! IVF² 辅助函数（从 ivf2.rs 拆分）
//!
//! 实现成熟度: [Partial]
//!
//! 属性过滤逻辑独立为自由函数，避免 Ivf2Index impl 过大。

use std::collections::{HashMap, HashSet};

use super::hnsw::VectorId;
use super::ivf2::{AttrFilter, AttrValue};

/// 应用属性过滤条件，返回候选向量集合
///
/// 无过滤条件时返回 None（表示不做属性过滤）。
/// 多个过滤条件取交集。
///
/// 编排逻辑（满足铁律 3）：每种 AttrFilter 的候选集计算委托给
/// `collect_eq` / `collect_in` / `collect_range`，本函数仅做迭代与交集合并。
pub(super) fn apply_filters(
    attr_inverted: &HashMap<String, HashMap<AttrValue, Vec<VectorId>>>,
    filters: &[AttrFilter],
) -> Option<Vec<VectorId>> {
    if filters.is_empty() {
        return None; // 无过滤
    }

    let mut result: Option<Vec<VectorId>> = None;
    for filter in filters {
        // 按 filter 类型收集候选向量集。
        let candidates = match filter {
            AttrFilter::Eq(name, val) => collect_eq(attr_inverted, name, val),
            AttrFilter::In(name, vals) => collect_in(attr_inverted, name, vals),
            AttrFilter::Range(name, min, max) => collect_range(attr_inverted, name, *min, *max),
        };
        // 与已有结果取交集（首次直接装载）。
        result = Some(match result {
            None => candidates,
            Some(prev) => {
                let set: HashSet<VectorId> = candidates.into_iter().collect();
                prev.into_iter().filter(|id| set.contains(id)).collect()
            }
        });
    }
    result
}

/// `Eq` 过滤：直接查倒排索引单值。
fn collect_eq(
    attr_inverted: &HashMap<String, HashMap<AttrValue, Vec<VectorId>>>,
    attr_name: &str,
    attr_value: &AttrValue,
) -> Vec<VectorId> {
    attr_inverted
        .get(attr_name)
        .and_then(|m| m.get(attr_value))
        .cloned()
        .unwrap_or_default()
}

/// `In` 过滤：多值查询，合并命中的倒排链。
fn collect_in(
    attr_inverted: &HashMap<String, HashMap<AttrValue, Vec<VectorId>>>,
    attr_name: &str,
    values: &[AttrValue],
) -> Vec<VectorId> {
    let mut ids = Vec::new();
    if let Some(index) = attr_inverted.get(attr_name) {
        for v in values {
            if let Some(list) = index.get(v) {
                ids.extend(list.iter().copied());
            }
        }
    }
    ids
}

/// `Range` 过滤：遍历该属性所有键，Int 类型且落在 [min,max] 区间内才收集。
fn collect_range(
    attr_inverted: &HashMap<String, HashMap<AttrValue, Vec<VectorId>>>,
    attr_name: &str,
    min: i64,
    max: i64,
) -> Vec<VectorId> {
    let mut ids = Vec::new();
    if let Some(index) = attr_inverted.get(attr_name) {
        for (value, list) in index {
            // 只对 Int 键做范围判定，其它类型跳过。
            if let AttrValue::Int(n) = value
                && *n >= min
                && *n <= max
            {
                ids.extend(list.iter().copied());
            }
        }
    }
    ids
}
