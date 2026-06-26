//! AerisFilter proptest 不变量测试
//!
//! 验证 Aeris Filter 自适应范围过滤器的语义不变量。

use proptest::prelude::*;

// 不变量 1: build 块数等于输入长度
#[test]
fn prop_build_preserves_block_count() {
    proptest!(|(blocks in prop::collection::vec((0i64..1000, 0i64..1000), 0..30))| {
        let mins: Vec<i64> = blocks.iter().map(|(a, _)| *a).collect();
        let maxs: Vec<i64> = blocks.iter().map(|(_, b)| *b).collect();
        let mins: Vec<i64> = mins.iter().zip(maxs.iter())
            .map(|(a, b)| (*a).min(*b)).collect();
        let maxs: Vec<i64> = mins.iter().zip(maxs.iter())
            .map(|(a, b)| (*a).max(*b)).collect();

        let n = mins.len();
        let f = pks_db::storage::aeris_filter::AerisFilter::build(mins, maxs);
        prop_assert_eq!(f.num_blocks(), n);
    });
}

// 不变量 2: query_point 结果对 query_range(x,x) 等价
#[test]
fn prop_query_point_equals_range_of_point() {
    proptest!(|(blocks in prop::collection::vec((0i64..100, 0i64..100), 1..15), key in 0i64..200)| {
        let mins: Vec<i64> = blocks.iter().map(|(a, _)| *a).collect();
        let maxs: Vec<i64> = blocks.iter().map(|(_, b)| *b).collect();
        let mins: Vec<i64> = mins.iter().zip(maxs.iter())
            .map(|(a, b)| (*a).min(*b)).collect();
        let maxs: Vec<i64> = mins.iter().zip(maxs.iter())
            .map(|(a, b)| (*a).max(*b)).collect();

        let f = pks_db::storage::aeris_filter::AerisFilter::build(mins, maxs);
        let point_result = f.query_point(key);
        let range_result = f.query_range(key, key);
        prop_assert_eq!(point_result, range_result);
    });
}

// 不变量 3: query_range 不 panic
#[test]
fn prop_query_range_no_panic() {
    proptest!(|(blocks in prop::collection::vec((0i64..200, 0i64..200), 0..20), low in 0i64..300, high in 0i64..300)| {
        let mins: Vec<i64> = blocks.iter().map(|(a, _)| *a).collect();
        let maxs: Vec<i64> = blocks.iter().map(|(_, b)| *b).collect();
        let mins: Vec<i64> = mins.iter().zip(maxs.iter())
            .map(|(a, b)| (*a).min(*b)).collect();
        let maxs: Vec<i64> = mins.iter().zip(maxs.iter())
            .map(|(a, b)| (*a).max(*b)).collect();

        let f = pks_db::storage::aeris_filter::AerisFilter::build(mins, maxs);
        let low = low.min(high);
        let high = low.max(high);
        let _result = f.query_range(low, high);
    });
}

// 不变量 4: query_point 不 panic
#[test]
fn prop_query_point_no_panic() {
    proptest!(|(blocks in prop::collection::vec((0i64..200, 0i64..200), 0..20), key in -100i64..300)| {
        let mins: Vec<i64> = blocks.iter().map(|(a, _)| *a).collect();
        let maxs: Vec<i64> = blocks.iter().map(|(_, b)| *b).collect();
        let mins: Vec<i64> = mins.iter().zip(maxs.iter())
            .map(|(a, b)| (*a).min(*b)).collect();
        let maxs: Vec<i64> = mins.iter().zip(maxs.iter())
            .map(|(a, b)| (*a).max(*b)).collect();

        let f = pks_db::storage::aeris_filter::AerisFilter::build(mins, maxs);
        let _result = f.query_point(key);
    });
}

// 不变量 5: 空过滤器查询返回空结果
#[test]
fn prop_empty_filter_query_returns_empty() {
    proptest!(|(low in -1000i64..1000, high in -1000i64..1000)| {
        let f = pks_db::storage::aeris_filter::AerisFilter::new();
        let low = low.min(high);
        let high = low.max(high);
        let result = f.query_range(low, high);
        prop_assert!(result.is_empty());
    });
}

// 不变量 6: new 和 default 等价
#[test]
fn prop_new_equals_default() {
    proptest!(|(_ in 0i64..1)| {
        let f1 = pks_db::storage::aeris_filter::AerisFilter::new();
        let f2 = pks_db::storage::aeris_filter::AerisFilter::default();
        prop_assert_eq!(f1.num_blocks(), f2.num_blocks());
    });
}

// 不变量 7: add_block 后 num_blocks 递增 1
#[test]
fn prop_add_block_increments_by_one() {
    proptest!(|(init_blocks in prop::collection::vec((0i64..100, 0i64..100), 0..10), new_min in 0i64..200, new_max in 0i64..200)| {
        let mut f = pks_db::storage::aeris_filter::AerisFilter::new();
        let mut count = 0;
        for (a, b) in init_blocks {
            let lo = a.min(b);
            let hi = a.max(b);
            f.add_block(lo, hi);
            count += 1;
        }
        let before = f.num_blocks();
        prop_assert_eq!(before, count);

        let lo = new_min.min(new_max);
        let hi = new_min.max(new_max);
        f.add_block(lo, hi);
        prop_assert_eq!(f.num_blocks(), before + 1);
    });
}

// 不变量 8: query_range 结果不包含重复索引
#[test]
fn prop_query_range_no_duplicates() {
    proptest!(|(blocks in prop::collection::vec((0i64..50, 0i64..50), 1..10), low in 0i64..100, high in 0i64..100)| {
        let mins: Vec<i64> = blocks.iter().map(|(a, _)| *a).collect();
        let maxs: Vec<i64> = blocks.iter().map(|(_, b)| *b).collect();
        let mins: Vec<i64> = mins.iter().zip(maxs.iter())
            .map(|(a, b)| (*a).min(*b)).collect();
        let maxs: Vec<i64> = mins.iter().zip(maxs.iter())
            .map(|(a, b)| (*a).max(*b)).collect();

        let f = pks_db::storage::aeris_filter::AerisFilter::build(mins, maxs);
        let low = low.min(high);
        let high = low.max(high);
        let result = f.query_range(low, high);

        let mut sorted = result.clone();
        sorted.sort();
        sorted.dedup();
        prop_assert_eq!(sorted.len(), result.len(),
            "query_range 不应返回重复索引");
    });
}

// 不变量 9: query_range 返回的索引都在合法范围内
#[test]
fn prop_query_range_indices_in_bounds() {
    proptest!(|(blocks in prop::collection::vec((0i64..50, 0i64..50), 1..10), low in 0i64..100, high in 0i64..100)| {
        let mins: Vec<i64> = blocks.iter().map(|(a, _)| *a).collect();
        let maxs: Vec<i64> = blocks.iter().map(|(_, b)| *b).collect();
        let mins: Vec<i64> = mins.iter().zip(maxs.iter())
            .map(|(a, b)| (*a).min(*b)).collect();
        let maxs: Vec<i64> = mins.iter().zip(maxs.iter())
            .map(|(a, b)| (*a).max(*b)).collect();

        let n = mins.len();
        let f = pks_db::storage::aeris_filter::AerisFilter::build(mins, maxs);
        let low = low.min(high);
        let high = low.max(high);
        let result = f.query_range(low, high);

        for idx in &result {
            prop_assert!(*idx < n, "索引 {} 应 < {}", idx, n);
        }
    });
}

// 不变量 10: query_range 返回的块确实与查询范围有交集
#[test]
fn prop_query_range_result_has_overlap() {
    proptest!(|(blocks in prop::collection::vec((0i64..30, 0i64..30), 1..8), low in 0i64..50, high in 0i64..50)| {
        let mins: Vec<i64> = blocks.iter().map(|(a, _)| *a).collect();
        let maxs: Vec<i64> = blocks.iter().map(|(_, b)| *b).collect();
        let mins: Vec<i64> = mins.iter().zip(maxs.iter())
            .map(|(a, b)| (*a).min(*b)).collect();
        let maxs: Vec<i64> = mins.iter().zip(maxs.iter())
            .map(|(a, b)| (*a).max(*b)).collect();

        let f = pks_db::storage::aeris_filter::AerisFilter::build(mins.clone(), maxs.clone());
        let low = low.min(high);
        let high = low.max(high);
        let result = f.query_range(low, high);

        for idx in &result {
            let block_min = mins[*idx];
            let block_max = maxs[*idx];
            let has_overlap = block_max >= low && block_min <= high;
            prop_assert!(has_overlap,
                "块 {} ([{}, {}]) 应与查询 [{}, {}] 有交集", idx, block_min, block_max, low, high);
        }
    });
}

// 不变量 11: build 后立即 query_range 不 panic (空块)
#[test]
fn prop_build_and_query_no_panic() {
    proptest!(|(blocks in prop::collection::vec((0i64..100, 0i64..100), 0..20))| {
        let mins: Vec<i64> = blocks.iter().map(|(a, _)| *a).collect();
        let maxs: Vec<i64> = blocks.iter().map(|(_, b)| *b).collect();
        let mins: Vec<i64> = mins.iter().zip(maxs.iter())
            .map(|(a, b)| (*a).min(*b)).collect();
        let maxs: Vec<i64> = mins.iter().zip(maxs.iter())
            .map(|(a, b)| (*a).max(*b)).collect();

        let f = pks_db::storage::aeris_filter::AerisFilter::build(mins, maxs);
        let _ = f.query_range(0, 0);
        let _ = f.query_range(-100, 0);
        let _ = f.query_range(0, 100);
        let _ = f.query_range(-100, 100);
        let _ = f.query_range(50, 150);
    });
}

// 不变量 12: 单点块 min==max 的精确查询返回该块
#[test]
fn prop_single_point_block_exact_query() {
    proptest!(|(key in 0i64..1000)| {
        let f = pks_db::storage::aeris_filter::AerisFilter::build(vec![key], vec![key]);
        let result = f.query_range(key, key);
        prop_assert_eq!(result, vec![0]);
    });
}

// 不变量 13: 单点块 min==max 的 miss 查询返回空
#[test]
fn prop_single_point_block_miss() {
    proptest!(|(key in 0i64..1000)| {
        let f = pks_db::storage::aeris_filter::AerisFilter::build(vec![key], vec![key]);
        let result = f.query_range(key + 1, key + 1);
        prop_assert!(result.is_empty());
    });
}
