//! pks-bitcask 字段索引集合代数属性测试
//!
//! Plan41 §11.18 第二轮：posting list 深水区——FieldPostingIndex / FieldIndexManager
//! 的集合代数契约（AND=交 / OR=并 / NOT=差 / insert-remove 对偶 / rebuild 重构不变式）。
//!
//! 全部走 JSON payload 路径（FORMAT_BINCODE 路径由 manager_tests 覆盖），
//! 属性不依赖 wire format（normalize 已保证两路径索引内容一致）。

use pks_bitcask::bitcask::field_index::{FieldIndexManager, FieldPostingIndex};
use proptest::prelude::*;
use serde_json::{json, Value};
use std::collections::HashSet;

/// 任意记录集：Vec<(record_ptr, status 字段值, city 字段值)>
/// 键域收敛（8 个 ptr × 3×3 值组合）保证集合运算有真实交集可验
fn any_record_set() -> impl Strategy<Value = Vec<(u64, u8, u8)>> {
    proptest::collection::vec(
        (0u64..8, 0u8..3, 0u8..3),
        0..40,
    )
}

fn make_manager() -> FieldIndexManager {
    FieldIndexManager::new(&["status".to_string(), "city".to_string()])
}

fn payload(status: u8, city: u8) -> Vec<u8> {
    serde_json::to_vec(&json!({
        "status": status,
        "city": format!("c{}", city),
        "note": "unindexed",
    }))
    .unwrap()
}

/// 从记录集构建索引
fn build(records: &[(u64, u8, u8)]) -> FieldIndexManager {
    let mut mgr = make_manager();
    for &(ptr, status, city) in records {
        mgr.insert_record(&payload(status, city), ptr);
    }
    mgr
}

proptest! {
    /// 属性 1：insert-remove 对偶——插入再移除同一 (value, ptr)，索引恢复原状
    #[test]
    fn prop_insert_remove_duality(
        extra_ptr in 8u64..16,
    ) {
        let mut idx = FieldPostingIndex::default();
        // 基线：插入若干 ptr（0..8 偶数），extra_ptr 取 8..16 保证不在基线内
        let expected: HashSet<u64> = (0..8).filter(|p| p % 2 == 0).collect();
        for &p in &expected {
            idx.insert("v", p);
        }
        let snapshot = idx.query_eq("v");

        // 插入新 ptr 后查询包含它
        idx.insert("v", extra_ptr);
        let after_insert = idx.query_eq("v");
        prop_assert!(after_insert.contains(&extra_ptr));

        // 移除后恢复基线
        idx.remove("v", extra_ptr);
        let after_remove = idx.query_eq("v");
        prop_assert_eq!(after_remove, snapshot.clone());

        // 幂等移除：再次 remove 无副作用
        idx.remove("v", extra_ptr);
        prop_assert_eq!(idx.query_eq("v"), snapshot);
    }

    /// 属性 2：AND = 交集——query_and 结果 = 各条件 query_eq 的交
    #[test]
    fn prop_and_is_intersection(records in any_record_set()) {
        let mgr = build(&records);
        let all: HashSet<u64> = records.iter().map(|(p, _, _)| *p).collect();

        for status in 0u8..3 {
            for city in 0u8..3 {
                let sv = json!(status);
                let cv = json!(format!("c{}", city));
                let conditions = [("status", &sv), ("city", &cv)];
                let and = mgr.query_and(&conditions);
                let s_set = mgr.query_eq("status", &json!(status));
                let c_set = mgr.query_eq("city", &json!(format!("c{}", city)));
                let manual: HashSet<u64> = s_set.intersection(&c_set).cloned().collect();
                prop_assert_eq!(and.clone(), manual, "AND must equal manual intersection");
                prop_assert!(and.is_subset(&all));
                let _ = &all;
            }
        }
    }

    /// 属性 3：OR = 并集——query_or 结果 = 各条件 query_eq 的并
    #[test]
    fn prop_or_is_union(records in any_record_set()) {
        let mgr = build(&records);
        for status in 0u8..3 {
            for city in 0u8..3 {
                let sv = json!(status);
                let cv = json!(format!("c{}", city));
                let conditions = [("status", &sv), ("city", &cv)];
                let or = mgr.query_or(&conditions);
                let s_set = mgr.query_eq("status", &json!(status));
                let c_set = mgr.query_eq("city", &json!(format!("c{}", city)));
                let manual: HashSet<u64> = s_set.union(&c_set).cloned().collect();
                prop_assert_eq!(or, manual, "OR must equal manual union");
            }
        }
    }

    /// 属性 4：NOT = 差集——query_not(all) = all - matched，且 NOT ∪ matched = all（排中律）
    #[test]
    fn prop_not_is_difference(records in any_record_set()) {
        let mgr = build(&records);
        let all: HashSet<u64> = records.iter().map(|(p, _, _)| *p).collect();
        let _ = &mgr;
        for status in 0u8..3 {
            let matched = mgr.query_eq("status", &json!(status));
            let not = mgr.query_not("status", &json!(status), &all);
            let manual: HashSet<u64> = all.difference(&matched).cloned().collect();
            prop_assert_eq!(not.clone(), manual, "NOT must equal set difference");

            // 排中律：matched ∪ not = all，matched ∩ not = ∅
            let union: HashSet<u64> = matched.union(&not).cloned().collect();
            prop_assert_eq!(union, all.clone(), "matched | not must cover all");
            prop_assert!(matched.is_disjoint(&not), "matched and not must be disjoint");
        }
    }

    /// 属性 5：De Morgan——NOT(a) ∩ NOT(b) = NOT(a OR b)
    /// （组合查询语义正确性的经典代数不变式）
    #[test]
    fn prop_de_morgan(records in any_record_set()) {
        let mgr = build(&records);
        let all: HashSet<u64> = records.iter().map(|(p, _, _)| *p).collect();

        for s1 in 0u8..3 {
            for s2 in 0u8..3 {
                let not_a = mgr.query_not("status", &json!(s1), &all);
                let not_b = mgr.query_not("status", &json!(s2), &all);
                let lhs: HashSet<u64> = not_a.intersection(&not_b).cloned().collect();

                let v1 = json!(s1);
                let v2 = json!(s2);
                let a_or_b = mgr.query_or(&[("status", &v1), ("status", &v2)]);
                let rhs: HashSet<u64> = all.difference(&a_or_b).cloned().collect();

                prop_assert_eq!(lhs, rhs, "De Morgan: not(a) & not(b) == not(a | b)");
            }
        }
    }

    /// 属性 6：remove_by_ptr 后该 ptr 从所有查询消失（反向索引一致性）
    #[test]
    fn prop_remove_by_ptr_purges_everywhere(
        records in any_record_set(),
        victim in 0u64..8,
    ) {
        let mut mgr = build(&records);
        mgr.remove_by_ptr(victim);
        for status in 0u8..3 {
            let hits = mgr.query_eq("status", &json!(status));
            prop_assert!(!hits.contains(&victim), "purged ptr must not match any query");
        }
        for city in 0u8..3 {
            let hits = mgr.query_eq("city", &json!(format!("c{}", city)));
            prop_assert!(!hits.contains(&victim));
        }
    }

    /// 属性 7：rebuild_from_records 不变式——清空重建后索引等价
    /// （compact 后索引重建路径的正确性契约）
    #[test]
    fn prop_rebuild_equivalence(records in any_record_set()) {
        let mgr_before = build(&records);
        let payloads: Vec<(Vec<u8>, u64)> = records
            .iter()
            .map(|&(p, s, c)| (payload(s, c), p))
            .collect();

        let mut mgr_after = make_manager();
        mgr_after.rebuild_from_records(&payloads);

        for status in 0u8..3 {
            let v = json!(status);
            prop_assert_eq!(
                mgr_before.query_eq("status", &v),
                mgr_after.query_eq("status", &v),
                "rebuild must preserve status index",
            );
        }
        for city in 0u8..3 {
            let v = json!(format!("c{}", city));
            prop_assert_eq!(
                mgr_before.query_eq("city", &v),
                mgr_after.query_eq("city", &v),
                "rebuild must preserve city index",
            );
        }
    }

    /// 属性 8：单字段 posting 的 len 守恒——len = 各值 posting 大小之和
    #[test]
    fn prop_len_matches_posting_sizes(records in any_record_set()) {
        let idx_mgr = build(&records);
        if let Some(index) = idx_mgr.get_field_index("status") {
            let by_len = index.len();
            let by_values: usize = (0u8..3)
                .map(|s| index.query_eq(&s.to_string()).len())
                .sum();
            prop_assert_eq!(by_len, by_values, "len must equal sum of posting sizes");
        }
    }

    /// 属性 9：非索引字段查询恒空 + 空条件 AND 恒空
    #[test]
    fn prop_unindexed_field_queries_empty(records in any_record_set()) {
        let mgr = build(&records);
        prop_assert!(mgr.query_eq("note", &json!("unindexed")).is_empty());
        prop_assert!(!mgr.has_field_index("note"));
        let empty: [(&str, &Value); 0] = [];
        prop_assert!(mgr.query_and(&empty).is_empty());
    }
}
