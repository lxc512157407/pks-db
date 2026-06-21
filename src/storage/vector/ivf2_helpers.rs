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
pub(super) fn apply_filters(
    attr_inverted: &HashMap<String, HashMap<AttrValue, Vec<VectorId>>>,
    filters: &[AttrFilter],
) -> Option<Vec<VectorId>> {
    if filters.is_empty() {
        return None; // 无过滤
    }

    let mut result: Option<Vec<VectorId>> = None;

    for filter in filters {
        let candidates = match filter {
            AttrFilter::Eq(attr_name, attr_value) => {
                // 直接查倒排索引
                attr_inverted
                    .get(attr_name)
                    .and_then(|m| m.get(attr_value))
                    .cloned()
                    .unwrap_or_default()
            }
            AttrFilter::In(attr_name, values) => {
                // 多值查询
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
            AttrFilter::Range(attr_name, min, max) => {
                // 范围查询：遍历该属性的所有值
                let mut ids = Vec::new();
                if let Some(index) = attr_inverted.get(attr_name) {
                    for (value, list) in index {
                        if let AttrValue::Int(n) = value {
                            if n >= min && n <= max {
                                ids.extend(list.iter().copied());
                            }
                        }
                    }
                }
                ids
            }
        };

        // 取交集
        match result {
            None => result = Some(candidates),
            Some(prev) => {
                let set: HashSet<VectorId> = candidates.into_iter().collect();
                result = Some(prev.into_iter().filter(|id| set.contains(id)).collect());
            }
        }
    }

    result
}
