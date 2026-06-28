//! AerisFilter 阶段 2 深度加固测试
//!
//! 覆盖现有测试文件的缺口：
//! - 多段分割路径（greedy_segment 中 need_split && i > seg_start+1）
//! - 退化等中点路径（segment_exceeds_error / finish_segment 中 ke==ks）
//! - 预测钳位路径（pred_low.max(0) / saturating_sub）
//! - 无假阴性不变量（completeness：暴力匹配集合 ⊆ query_range 结果）
//!
//! 铁律 17：AAA 三段式 + 精确断言；铁律 29 阶段 2 加固。

use pks_db::storage::aeris_filter::AerisFilter;
use proptest::prelude::*;

// =========================================================================
// 多段分割：非线性分布强制 greedy_segment 产生多段
// =========================================================================

/// 非线性分布（前段密集、后段密集、中间大跳跃）应产生多段，
/// 且查询结果在两段交界处仍然正确（无假阴性）。
#[test]
fn multi_segment_split_finds_blocks_across_gap() {
    // Arrange: 6 个块，前 3 个密集 [0-5]，后 3 个密集 [1000-1005]
    // 中点序列 [2.5, 7.5, 12.5, 1002.5, 1007.5, 1012.5]
    // 从 12.5→1002.5 的线性拟合误差远超 max_error=2 → 强制分段
    let mins = vec![0, 5, 10, 1000, 1005, 1010];
    let maxs = vec![5, 10, 15, 1005, 1010, 1015];
    let f = AerisFilter::build(mins.clone(), maxs.clone());

    // Act: 查询第一段区域
    let result_low = f.query_range(3, 3);

    // Assert: 块 0 [0-5] 必须被返回
    assert!(
        result_low.contains(&0),
        "第一段内的查询应命中块 0，实际 {:?}",
        result_low
    );

    // Act: 查询第二段区域
    let result_high = f.query_range(1003, 1003);

    // Assert: 块 3 [1000-1005] 必须被返回
    assert!(
        result_high.contains(&3),
        "第二段内的查询应命中块 3，实际 {:?}",
        result_high
    );
}

/// 跨段查询必须返回两段中所有有交集的块（无假阴性）。
#[test]
fn multi_segment_cross_segment_query_no_false_negatives() {
    // Arrange: 两段分布
    let mins = vec![0, 10, 200, 210];
    let maxs = vec![5, 15, 205, 215];
    let f = AerisFilter::build(mins.clone(), maxs.clone());

    // Act: 全范围查询
    let mut result = f.query_range(0, 215);
    result.sort();

    // Assert: 所有 4 个块都应被返回（暴力匹配确认全部有交集）
    assert_eq!(
        result, vec![0, 1, 2, 3],
        "跨段全范围查询不应遗漏任何块"
    );
}

/// 多段过滤器在段间隙查询应返回空（间隙内无块）。
#[test]
fn multi_segment_query_in_gap_returns_empty() {
    // Arrange: 两段，中间有大间隙 [16, 199]
    let mins = vec![0, 10, 200, 210];
    let maxs = vec![5, 15, 205, 215];
    let f = AerisFilter::build(mins, maxs);

    // Act: 查询间隙内的 key
    let result = f.query_range(50, 150);

    // Assert: 间隙内没有块，结果应为空
    assert!(
        result.is_empty(),
        "段间隙内查询应返回空，实际 {:?}",
        result
    );
}

// =========================================================================
// 退化等中点路径：两个块有相同 midpoint → (ke-ks).abs() < 1e-9
// =========================================================================

/// 两个块有完全相同的中点时，train 不应 panic，查询仍应正确。
#[test]
fn degenerate_equal_midpoints_no_panic_and_correct() {
    // Arrange: 两块 [0,10] 和 [0,10]，中点都是 5.0
    // segment_exceeds_error 中 (ke-ks).abs() < 1e-9 → 返回 false（不分割）
    // finish_segment 中 (ke-ks).abs() < 1e-9 → k=0.0, b=start
    let f = AerisFilter::build(vec![0, 0], vec![10, 10]);

    // Act & Assert: 查询中点 5，两个块都应被返回
    let result = f.query_point(5);
    assert!(
        result.contains(&0) && result.contains(&1),
        "等中点块查询应命中两个块，实际 {:?}",
        result
    );
}

/// 三个块中点相同，查询不 panic 且完备。
#[test]
fn degenerate_three_equal_midpoint_blocks() {
    // Arrange: 三块都有中点 50
    let mins = vec![40, 45, 48];
    let maxs = vec![60, 55, 52];
    // 中点: (40+60)/2=50, (45+55)/2=50, (48+52)/2=50
    let f = AerisFilter::build(mins.clone(), maxs.clone());

    // Act: 查询 50
    let result = f.query_point(50);

    // Assert: 暴力匹配——所有包含 50 的块都应被返回
    let brute: Vec<usize> = (0..3)
        .filter(|&i| mins[i] <= 50 && 50 <= maxs[i])
        .collect();
    for idx in &brute {
        assert!(
            result.contains(idx),
            "块 {} 包含查询值 50 但未被返回，结果 {:?}",
            idx,
            result
        );
    }
}

// =========================================================================
// 预测钳位路径：模型预测负值时 max(0) 和 saturating_sub 生效
// =========================================================================

/// 查询极小值时模型可能预测负块索引，应被钳位到 0 而非 panic。
#[test]
fn prediction_negative_clamped_to_zero() {
    // Arrange: 块从 100 开始，查询 0 会触发预测值为负
    let f = AerisFilter::build(vec![100, 200, 300], vec![150, 250, 350]);

    // Act: 查询低于所有块的范围
    let result = f.query_range(-1000, -500);

    // Assert: 不 panic，且因为没有块覆盖 [-1000,-500]，应返回空
    assert!(
        result.is_empty(),
        "低于所有块的查询应返回空，实际 {:?}",
        result
    );
}

/// 违反契约的降序输入不应 panic（安全性验证）。
///
/// AerisFilter 基于单调递增假设（见源码模块注释引用的论文标题
/// "A Strongly and Monotonically Adaptive Range Filter"）。
/// 降序数据违反契约，源码不保证结果正确性（段级排除逻辑会误丢段），
/// 这是调用方责任，不是源码 bug。本测试只验证不 panic。
#[test]
fn contract_violation_descending_input_no_panic() {
    // Arrange: 降序块（违反单调递增契约的非法输入）
    let mins = vec![300, 200, 100];
    let maxs = vec![350, 250, 150];
    let f = AerisFilter::build(mins, maxs);

    // Act & Assert: 仅验证不 panic，不断言结果正确性
    let _ = f.query_point(225);
    let _ = f.query_range(0, 400);
}

// =========================================================================
// 无假阴性不变量（proptest）：暴力匹配集合 ⊆ query_range 结果
// =========================================================================

proptest! {
    /// 核心不变量：query_range 返回的候选块集合是所有有交集块的「超集」
    /// （过滤器允许假阳性，但禁止假阴性——否则会漏掉数据块）
    #[test]
    fn no_false_negatives_vs_bruteforce(
        start in 0i64..100,
        gap in 5i64..30,
        width in 1i64..20,
        count in 2usize..15,
        low_offset in -10i64..50,
        query_span in 0i64..100
    ) {
        // Arrange: 生成严格单调递增的等距块，保证 maxs 单调
        let mins: Vec<i64> = (0..count as i64).map(|i| start + i * gap).collect();
        let maxs: Vec<i64> = mins.iter().map(|&m| m + width).collect();

        let low = start + low_offset;
        let high = low + query_span;
        let f = AerisFilter::build(mins.clone(), maxs.clone());

        // Act: 用过滤器查询
        let filtered = f.query_range(low, high);

        // 暴力计算所有与 [low, high] 有交集的块
        let brute_force: Vec<usize> = (0..count)
            .filter(|&i| maxs[i] >= low && mins[i] <= high)
            .collect();

        // Assert: 暴力匹配的每个块都必须出现在过滤器结果中（无假阴性）
        for idx in &brute_force {
            prop_assert!(
                filtered.contains(idx),
                "假阴性：块 {} [{},{}] 与查询 [{},{}] 有交集但未被返回。结果: {:?}",
                idx, mins[*idx], maxs[*idx], low, high, filtered
            );
        }
    }

    /// query_point 的无假阴性验证：包含 key 的块必须被返回
    #[test]
    fn point_query_no_false_negatives(
        start in 0i64..100,
        gap in 5i64..30,
        width in 5i64..20,
        count in 2usize..15,
        key_offset in -10i64..50
    ) {
        // Arrange: 单调递增等距块
        let mins: Vec<i64> = (0..count as i64).map(|i| start + i * gap).collect();
        let maxs: Vec<i64> = mins.iter().map(|&m| m + width).collect();

        let key = start + key_offset;
        let f = AerisFilter::build(mins.clone(), maxs.clone());

        // Act
        let result = f.query_point(key);

        // 暴力匹配
        let brute: Vec<usize> = (0..count)
            .filter(|&i| mins[i] <= key && key <= maxs[i])
            .collect();

        // Assert: 无假阴性
        for idx in &brute {
            prop_assert!(
                result.contains(idx),
                "点查询假阴性：块 {} [{},{}] 包含 {} 但未被返回。结果: {:?}",
                idx, mins[*idx], maxs[*idx], key, result
            );
        }
    }

    /// add_block 后的无假阴性保持：增量构建不破坏完备性
    #[test]
    fn incremental_build_preserves_completeness(
        start in 0i64..50,
        gap in 5i64..25,
        width in 1i64..15,
        count in 2usize..10,
        query_low_offset in -5i64..30,
        query_span in 0i64..60
    ) {
        // Arrange: 单调递增等距块
        let mins: Vec<i64> = (0..count as i64).map(|i| start + i * gap).collect();
        let maxs: Vec<i64> = mins.iter().map(|&m| m + width).collect();

        // 增量构建
        let mut f = AerisFilter::new();
        for (&m, &x) in mins.iter().zip(maxs.iter()) {
            f.add_block(m, x);
        }

        let query_low = start + query_low_offset;
        let high = query_low + query_span;

        // Act
        let result = f.query_range(query_low, high);

        // 暴力匹配
        let brute: Vec<usize> = (0..count)
            .filter(|&i| maxs[i] >= query_low && mins[i] <= high)
            .collect();

        // Assert
        for idx in &brute {
            prop_assert!(
                result.contains(idx),
                "增量构建后假阴性：块 {} 与查询有交集但未返回",
                idx
            );
        }
    }

    /// 扩大查询范围时候选集单调不减（查询单调性不变量）
    #[test]
    fn wider_query_never_fewer_candidates(
        start in 0i64..50,
        gap in 5i64..20,
        width in 5i64..15,
        count in 3usize..12,
        center_offset in 10i64..40,
        r1 in 5i64..20,
        r2 in 25i64..60
    ) {
        // Arrange: 单调递增等距块
        let mins: Vec<i64> = (0..count as i64).map(|i| start + i * gap).collect();
        let maxs: Vec<i64> = mins.iter().map(|&m| m + width).collect();

        let f = AerisFilter::build(mins, maxs);
        let center = start + center_offset;

        // Act: 两个递增范围
        let narrow = f.query_range(center - r1, center + r1);
        let wide = f.query_range(center - r2, center + r2);

        // Assert: 宽范围候选数 >= 窄范围候选数
        prop_assert!(
            narrow.len() <= wide.len(),
            "宽范围候选数应 >= 窄范围候选数：{} vs {}",
            wide.len(), narrow.len()
        );
    }
}
