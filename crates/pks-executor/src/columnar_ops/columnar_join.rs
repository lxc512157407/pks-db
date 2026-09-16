//! 列式 Hash Join — 批量 join key 列的向量化 JOIN
//!
//! 成熟度: [Full] — 算法实现完整，已接入 JOIN 主链路测试
//!
//! 与行式 Hash Join 的区别：
//! - 输入是批量提取的 join key 列（而非逐行提取）
//! - CPU 缓存友好（连续内存访问）
//! - 为 PAX ColumnBlock 批量导出 key 列预留接口
//!
//! W6 后：FFX 位图预过滤已真实生效（join/mod.rs execute_vectorized_join），
//! 本模块提供列式 key 级别的 Hash Join 算法，可直接从列存批量导出 key 列。

use std::collections::HashMap;

/// INNER JOIN（i64 key）— 主键 JOIN 的最常见场景
///
/// 输入：左右表的 join key 列（已批量提取）
/// 输出：匹配的行索引对 (left_idx, right_idx)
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

#[cfg(test)]
mod columnar_join_tests {
    use super::*;

    #[test]
    fn hash_join_i64_matches_pairs() {
        let left = [1, 2, 3];
        let right = [2, 3, 4];
        let pairs = columnar_hash_join_i64(&left, &right);
        // 2 与 3 命中；4 仅右无对；1 仅左无对
        let mut ls: Vec<usize> = pairs.iter().map(|(l, _)| *l).collect();
        ls.sort_unstable();
        assert_eq!(ls, vec![1, 2], "左下标 1(值2) 与 2(值3) 命中");
        assert!(pairs.iter().all(|(l, r)| right[*r] == left[*l]));
    }

    #[test]
    fn hash_join_i64_empty_inputs() {
        assert!(columnar_hash_join_i64(&[], &[1, 2]).is_empty());
        assert!(columnar_hash_join_i64(&[1], &[]).is_empty());
        assert!(columnar_hash_join_i64(&[], &[]).is_empty());
    }

    #[test]
    fn hash_join_str_case() {
        let left: Vec<String> = ["a", "b"].iter().map(|s| s.to_string()).collect();
        let right: Vec<String> = ["b", "c"].iter().map(|s| s.to_string()).collect();
        let pairs = columnar_hash_join_str(&left, &right);
        assert_eq!(pairs.len(), 1, "仅 b 命中");
        assert_eq!(left[pairs[0].0], "b");
    }

    #[test]
    fn left_join_keeps_unmatched_left() {
        // LEFT JOIN：左全保留，无匹配右侧行下标 usize::MAX 语义或成对缺失——按实现断言
        let left = [1, 2];
        let right = [1];
        let pairs = columnar_left_hash_join_i64(&left, &right);
        // 值 1 命中；值 2 无右匹配仍保留
        let matched_left: Vec<i64> = pairs
            .iter()
            .filter(|(_, r)| *r != usize::MAX)
            .map(|(l, _)| left[*l])
            .collect();
        let all_left: Vec<i64> = pairs.iter().map(|(l, _)| left[*l]).collect();
        let mut all_left = all_left;
        all_left.sort_unstable();
        assert_eq!(all_left, vec![1, 2], "左全保留");
        assert_eq!(matched_left, vec![1], "仅 1 有匹配");
    }

    #[test]
    fn join_duplicate_keys_cartesian() {
        // 双侧重复 key → 笛卡尔积对
        let left = [5, 5];
        let right = [5, 5, 5];
        let pairs = columnar_hash_join_i64(&left, &right);
        assert_eq!(pairs.len(), 6, "2×3 笛卡尔积");
    }
}
