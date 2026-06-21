//! 列式 Hash Join — 批量 join key 列的向量化 JOIN
//!
//! 成熟度: [Partial] — 算法实现完成，尚未接入 PAX ColumnBlock
//!
//! 与行式 Hash Join 的区别：
//! - 输入是批量提取的 join key 列（而非逐行提取）
//! - CPU 缓存友好（连续内存访问）
//! - 为 PAX ColumnBlock 批量导出 key 列预留接口
//!
//! Plan 8 Phase 2 后续：接入 ColumnBlock 后，可直接从列存批量导出 key 列，
//! 跳过行解码阶段，实现真正的列式 JOIN。

use std::collections::HashMap;

/// INNER JOIN（i64 key）— 主键 JOIN 的最常见场景
///
/// 输入：左右表的 join key 列（已批量提取）
/// 输出：匹配的行索引对 (left_idx, right_idx)
#[allow(dead_code)]
pub fn columnar_hash_join_i64(left_keys: &[i64], right_keys: &[i64]) -> Vec<(usize, usize)> {
    // Build 阶段：左表 key → 行索引列表
    let mut build_map: HashMap<i64, Vec<usize>> = HashMap::with_capacity(left_keys.len());
    for (idx, &key) in left_keys.iter().enumerate() {
        build_map.entry(key).or_default().push(idx);
    }

    // Probe 阶段：右表 key 批量查找
    let mut matches = Vec::with_capacity(right_keys.len());
    for (r_idx, &key) in right_keys.iter().enumerate() {
        if let Some(l_indices) = build_map.get(&key) {
            for &l_idx in l_indices {
                matches.push((l_idx, r_idx));
            }
        }
    }
    matches
}

/// INNER JOIN（String key）— 字符串字段 JOIN
#[allow(dead_code)]
pub fn columnar_hash_join_str(left_keys: &[String], right_keys: &[String]) -> Vec<(usize, usize)> {
    let mut build_map: HashMap<&str, Vec<usize>> = HashMap::with_capacity(left_keys.len());
    for (idx, key) in left_keys.iter().enumerate() {
        build_map.entry(key.as_str()).or_default().push(idx);
    }

    let mut matches = Vec::with_capacity(right_keys.len());
    for (r_idx, key) in right_keys.iter().enumerate() {
        if let Some(l_indices) = build_map.get(key.as_str()) {
            for &l_idx in l_indices {
                matches.push((l_idx, r_idx));
            }
        }
    }
    matches
}

/// LEFT JOIN（i64 key）— 左表无匹配时保留行（right_idx = usize::MAX 标记 NULL 侧）
#[allow(dead_code)]
pub fn columnar_left_hash_join_i64(left_keys: &[i64], right_keys: &[i64]) -> Vec<(usize, usize)> {
    // Build 用右表（LEFT JOIN 的被探测侧）
    let mut build_map: HashMap<i64, Vec<usize>> = HashMap::with_capacity(right_keys.len());
    for (idx, &key) in right_keys.iter().enumerate() {
        build_map.entry(key).or_default().push(idx);
    }

    let mut matches = Vec::with_capacity(left_keys.len());
    for (l_idx, &key) in left_keys.iter().enumerate() {
        match build_map.get(&key) {
            Some(r_indices) => {
                for &r_idx in r_indices {
                    matches.push((l_idx, r_idx));
                }
            }
            None => {
                matches.push((l_idx, usize::MAX));
            }
        }
    }
    matches
}
