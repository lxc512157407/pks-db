//! R树空间索引 Proptest（pks-spatial）。
//!
//! 被测：RTreeIndex::insert + search_window / search_contains（rtree 模块）。
//!
//! 属性（随机点集 × 随机查询窗）：
//! 1. 查全性：矩形内插入的点，窗口查询必须全部返回（无假阴性）
//! 2. 查准性：返回的 RowId 其 MBR 必与查询窗相交（无假阳性，点域内）
//! 3. 不变性：重复查询同窗结果一致
use pks_spatial::rtree::geom::Mbr;
use pks_spatial::rtree::types::RTreeIndex;
use proptest::prelude::*;

/// 随机点：离散网格坐标（0..50，f32 域内精确表示，避免浮点边界争议）
fn arb_point() -> impl Strategy<Value = [f64; 2]> {
    (0u32..50, 0u32..50).prop_map(|(x, y)| [x as f64, y as f64])
}

fn arb_tree() -> impl Strategy<Value = (RTreeIndex, Vec<[f64; 2]>)> {
    proptest::collection::vec(arb_point(), 1..60).prop_map(|points| {
        let mut tree = RTreeIndex::default();
        for (i, p) in points.iter().enumerate() {
            tree.insert(i as u64, Mbr::from_point(*p));
        }
        (tree, points)
    })
}

/// 随机查询窗（网格内矩形，min <= max 保证）
fn arb_window() -> impl Strategy<Value = ([f64; 2], [f64; 2])> {
    (0u32..50, 0u32..50, 0u32..50, 0u32..50).prop_map(|(x1, y1, x2, y2)| {
        let min = [x1.min(x2) as f64, y1.min(y2) as f64];
        let max = [x1.max(x2) as f64, y1.max(y2) as f64];
        (min, max)
    })
}

fn point_in_window(p: [f64; 2], min: &[f64; 2], max: &[f64; 2]) -> bool {
    p[0] >= min[0] && p[0] <= max[0] && p[1] >= min[1] && p[1] <= max[1]
}

proptest! {
    /// 属性 1+2：窗口查询查全 + 查准（网格域无浮点边界争议）
    #[test]
    fn prop_window_query_correct(
        (tree, points) in arb_tree(),
        (wmin, wmax) in arb_window(),
    ) {
        let query = Mbr { min: [wmin[0] as f32, wmin[1] as f32], max: [wmax[0] as f32, wmax[1] as f32] };
        let result = tree.search_window(&query);

        // 期望集合：窗口内全部点（按 rowid）
        let expected: std::collections::HashSet<u64> = points
            .iter()
            .enumerate()
            .filter(|(_, p)| point_in_window(**p, &wmin, &wmax))
            .map(|(i, _)| i as u64)
            .collect();

        // 查全：expected ⊆ result
        let got: std::collections::HashSet<u64> = result.iter().copied().collect();
        for id in &expected {
            prop_assert!(got.contains(id), "假阴性: 点 {id} 在窗口内但未返回");
        }
        // 查准：result ⊆ expected
        for id in &got {
            prop_assert!(expected.contains(id), "假阳性: 点 {id} 不在窗口内但被返回");
        }
    }

    /// 属性 3：同窗重复查询结果一致
    #[test]
    fn prop_window_query_deterministic(
        (tree, _) in arb_tree(),
        (wmin, wmax) in arb_window(),
    ) {
        let query = Mbr { min: [wmin[0] as f32, wmin[1] as f32], max: [wmax[0] as f32, wmax[1] as f32] };
        let mut r1 = tree.search_window(&query);
        let r2 = tree.search_window(&query);
        r1.sort();
        let mut r2s = r2.clone();
        r2s.sort();
        prop_assert_eq!(r1, r2s);
    }
}
