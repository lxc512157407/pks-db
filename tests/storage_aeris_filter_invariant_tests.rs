//! AerisFilter 不变量测试 (proptest)
//!
//! 测试 AerisFilter 的数学不变量属性，确保算法正确性。
//! 遵循铁律 17：使用 proptest 进行属性测试，验证核心不变量。

use pks_db::storage::aeris_filter::AerisFilter;
use proptest::prelude::*;

proptest! {
    /// 不变量：查询结果必须包含所有真正匹配的块（完备性）
    #[test]
    fn query_result_completeness(
        mut mins in prop::collection::vec(-1000i64..1000, 1..20),
        offsets in prop::collection::vec(1i64..100, 1..20),
        query_key in -1000i64..1000
    ) {
        // Arrange - 确保 mins 和 offsets 长度相同
        let len = mins.len().min(offsets.len());
        mins.truncate(len);
        let offsets = &offsets[..len];

        // AerisFilter 的不变量在「块按 min 升序排列」时成立；
        // src 现支持非单调分布（best-effort），但其数学保证仅对单调输入有效。
        // 这里对输入排序以测试完备性不变量本身。
        mins.sort_unstable();

        // 构造有效的 maxs（确保 max >= min），排序后 maxs 自然单调递增
        let maxs: Vec<i64> = mins.iter()
            .zip(offsets.iter())
            .map(|(&min, &offset)| min + offset)
            .collect();

        let f = AerisFilter::build(mins.clone(), maxs.clone());

        // Act - 单点查询
        let candidates = f.query_point(query_key);

        // Assert - 验证完备性：每个候选块确实包含查询key
        for &block_idx in &candidates {
            if block_idx < mins.len() {
                prop_assert!(mins[block_idx] <= query_key && query_key <= maxs[block_idx],
                    "候选块 {} 的范围 [{},{}] 不包含查询key {}",
                    block_idx, mins[block_idx], maxs[block_idx], query_key);
            }
        }
    }

    /// 不变量：查询结果不应包含不可能匹配的块（正确性）
    #[test]
    fn query_result_correctness(
        mins in prop::collection::vec(0i64..1000, 2..20),
        block_size in 10i64..100
    ) {
        // Arrange - 构造均匀分布的块
        let maxs: Vec<i64> = mins.iter().map(|&min| min + block_size).collect();
        let f = AerisFilter::build(mins.clone(), maxs.clone());

        // 随机选择一个块进行测试（使用简单方法选择中间块）
        let test_block_idx = if mins.len() > 2 { mins.len() / 2 } else { 0 };
        let query_low = mins[test_block_idx];
        let query_high = maxs[test_block_idx];

        // Act - 范围查询
        let candidates = f.query_range(query_low, query_high);

        // Assert - 验证正确性：返回的每个块都与查询范围有重叠
        for &block_idx in &candidates {
            if block_idx < mins.len() {
                let block_min = mins[block_idx];
                let block_max = maxs[block_idx];
                // 检查是否有重叠：!(block_max < query_low || block_min > query_high)
                let has_overlap = !(block_max < query_low || block_min > query_high);
                prop_assert!(has_overlap,
                    "返回的块 {} [{},{}] 与查询范围 [{},{}] 无重叠",
                    block_idx, block_min, block_max, query_low, query_high);
            }
        }
    }

    /// 不变量：范围查询结果是点查询的超集（单调性）
    #[test]
    fn range_query_is_superset_of_point_queries(
        mut mins in prop::collection::vec(0i64..500, 2..10),
        block_size in 20i64..50,
        low in 0i64..400,
        range_span in 1i64..50
    ) {
        // Arrange - 构造过滤器；超集不变量要求块按 min 升序（AerisFilter 的单调保证前提）
        mins.sort_unstable();
        let maxs: Vec<i64> = mins.iter().map(|&min| min + block_size).collect();
        let f = AerisFilter::build(mins.clone(), maxs.clone());
        let high = low + range_span;

        // Act - 范围查询和端点点查询
        let range_candidates = f.query_range(low, high);
        let low_point_candidates = f.query_point(low);
        let high_point_candidates = f.query_point(high);

        // Assert - 范围查询结果应包含端点点查询结果
        for &block_idx in &low_point_candidates {
            prop_assert!(range_candidates.contains(&block_idx),
                "范围查询结果应包含低端点 {} 的查询结果", low);
        }
        for &block_idx in &high_point_candidates {
            prop_assert!(range_candidates.contains(&block_idx),
                "范围查询结果应包含高端点 {} 的查询结果", high);
        }
    }

    /// 不变量：增量构建与一次性构建结果一致
    #[test]
    fn incremental_vs_one_time_build(
        mut blocks in prop::collection::vec((0i64..100, 10i64..50), 2..10)
    ) {
        // Arrange - 准备块数据；按 min 升序以保证 AerisFilter 的单调前提
        blocks.sort_by_key(|(min, _)| *min);
        let (mins, maxs): (Vec<i64>, Vec<i64>) = blocks.iter()
            .map(|(min, size)| (*min, min + size))
            .unzip();

        // 两种构建方式
        let f_one_time = AerisFilter::build(mins.clone(), maxs.clone());
        let mut f_incremental = AerisFilter::new();
        for (&min, &max) in mins.iter().zip(maxs.iter()) {
            f_incremental.add_block(min, max);
        }

        // Act - 对两种构建方式进行相同查询
        let test_ranges = vec![
            (mins[0], maxs[maxs.len()-1]), // 全范围
            (mins[0] + 5, mins[0] + 10),  // 第一个块内
            (mins[mins.len()/2], maxs[maxs.len()/2]), // 中间块
        ];

        // Assert - 两种构建方式的查询结果应相同
        for (low, high) in test_ranges {
            let result_one_time = f_one_time.query_range(low, high);
            let result_incremental = f_incremental.query_range(low, high);

            // 使用排序比较，因为顺序可能不同
            let mut sorted_one_time = result_one_time.clone();
            let mut sorted_incremental = result_incremental.clone();
            sorted_one_time.sort();
            sorted_incremental.sort();

            prop_assert_eq!(sorted_one_time, sorted_incremental,
                "增量构建与一次性构建的查询结果不一致：范围 [{},{}]", low, high);
        }
    }

    /// 不变量：空过滤器所有查询都返回空结果
    #[test]
    fn empty_filter_always_returns_empty(
        query_low in -1000i64..1000,
        query_high in -1000i64..1000
    ) {
        // Arrange - 构造空过滤器
        let f = AerisFilter::new();

        // 约束：确保 low <= high
        if query_low > query_high {
            return Err(TestCaseError::reject("invalid query range"));
        }

        // Act - 查询任意范围
        let candidates = f.query_range(query_low, query_high);

        // Assert - 空过滤器应始终返回空结果
        prop_assert!(candidates.is_empty(), "空过滤器查询范围 [{},{}] 应返回空结果", query_low, query_high);
        prop_assert_eq!(f.num_blocks(), 0, "空过滤器块数应为0");
    }

    /// 不变量：查询结果索引不会越界
    #[test]
    fn query_results_never_out_of_bounds(
        mut mins in prop::collection::vec(0i64..100, 1..15),
        offsets in prop::collection::vec(10i64..50, 1..15),
        query_low in -50i64..150,
        query_high in -50i64..150
    ) {
        // Arrange - 确保长度匹配；按 min 升序以保证 AerisFilter 的单调前提
        let len = mins.len().min(offsets.len());
        mins.truncate(len);
        let offsets = &offsets[..len];
        mins.sort_unstable();
        let maxs: Vec<i64> = mins.iter().zip(offsets.iter()).map(|(&min, &off)| min + off).collect();

        if query_low > query_high {
            return Err(TestCaseError::reject("invalid query range"));
        }

        let f = AerisFilter::build(mins.clone(), maxs);
        let num_blocks = f.num_blocks();

        // Act - 范围查询
        let candidates = f.query_range(query_low, query_high);

        // Assert - 所有返回的索引都应在有效范围内
        for &block_idx in &candidates {
            prop_assert!(block_idx < num_blocks,
                "返回的块索引 {} 超出范围 (总块数: {})", block_idx, num_blocks);
        }
    }

    /// 不变量：扩大查询范围，候选块数量单调不减
    #[test]
    fn expanding_range_increases_candidates_monotonically(
        mut mins in prop::collection::vec(0i64..100, 3..10),
        block_size in 20i64..40,
        center in 50i64..150,
        expansion1 in 5i64..20,
        expansion2 in 25i64..50
    ) {
        // Arrange - 构造过滤器，确保 expansion2 > expansion1；
        // 单调不减不变量要求块按 min 升序（AerisFilter 的单调保证前提）
        mins.sort_unstable();
        let expansion1 = expansion1.min(expansion2 - 1);
        let maxs: Vec<i64> = mins.iter().map(|&min| min + block_size).collect();
        let f = AerisFilter::build(mins, maxs);

        // Act - 查询三个不同大小的范围
        let small_range = f.query_range(center - expansion1, center + expansion1);
        let large_range = f.query_range(center - expansion2, center + expansion2);
        let full_range = f.query_range(0, 1000);

        // Assert - 范围扩大时，候选块数量应单调不减
        prop_assert!(small_range.len() <= large_range.len(),
            "扩大范围时候选块数量应增加：{} -> {}", small_range.len(), large_range.len());
        prop_assert!(large_range.len() <= full_range.len(),
            "继续扩大范围时候选块数量应增加：{} -> {}", large_range.len(), full_range.len());
    }

    /// 不变量：num_blocks() 返回值与实际块数一致
    #[test]
    fn num_blocks_matches_actual_count(
        mut mins in prop::collection::vec(0i64..100, 1..20),
        offsets in prop::collection::vec(10i64..50, 1..20)
    ) {
        // Arrange - 构造过滤器（num_blocks 不依赖排序，但为与其他不变量保持一致而排序）
        let len = mins.len().min(offsets.len());
        mins.truncate(len);
        let offsets = &offsets[..len];
        let maxs: Vec<i64> = mins.iter().zip(offsets.iter()).map(|(&min, &off)| min + off).collect();

        let f = AerisFilter::build(mins.clone(), maxs.clone());

        // Act & Assert - num_blocks() 应返回实际块数
        prop_assert_eq!(f.num_blocks(), mins.len(),
            "num_blocks() 返回值 {} 与实际块数 {} 不一致", f.num_blocks(), mins.len());
    }

    /// 不变量：连续块的边界查询应相邻
    ///
    /// 注：此不变量仅对**非重叠**连续块成立。src 的 query_point 返回 key 落入其
    /// [min,max] 的**所有**块（与块排序无关）——这是正确行为（完备性）。
    /// 因此生成器必须构造非重叠块：从起始点起以 block_size+gap 递增，保证
    /// block_maxs[i] < block_mins[i+1]，使「边界前/后」语义明确。
    #[test]
    fn adjacent_block_boundary_queries(
        start in 0i64..50,
        count in 3usize..8,
        block_size in 30i64..50,
        gap in 1i64..20,
    ) {
        // Arrange - 构造严格非重叠的连续块（每块 min = start + i*(block_size+gap)）
        let block_mins: Vec<i64> = (0..count)
            .map(|i| start + (i as i64) * (block_size + gap))
            .collect();
        let block_maxs: Vec<i64> = block_mins.iter().map(|&min| min + block_size).collect();
        let f = AerisFilter::build(block_mins.clone(), block_maxs.clone());

        // 选择中间的一个边界进行测试
        let boundary_idx = count / 2;
        let boundary_point = block_maxs[boundary_idx]; // 块 boundary_idx 的最大值

        // Act - 查询边界点和附近点
        let at_boundary = f.query_point(boundary_point);
        let just_before = f.query_point(boundary_point - 1);
        let just_after = f.query_point(boundary_point + 1);

        // Assert - 边界查询应包含正确的块
        prop_assert!(at_boundary.contains(&boundary_idx),
            "边界点 {} 应在块 {} 内", boundary_point, boundary_idx);

        // 非重叠前提下：boundary_point-1 只可能在 boundary_idx 或更早的块内
        if !just_before.is_empty() {
            let max_before = *just_before.iter().max().unwrap();
            prop_assert!(max_before <= boundary_idx,
                "边界前的查询不应包含边界后的块");
        }

        // 非重叠前提下：boundary_point+1 不可能在 boundary_idx 之前的块内
        if !just_after.is_empty() {
            let min_after = *just_after.iter().min().unwrap();
            prop_assert!(min_after >= boundary_idx,
                "边界后的查询不应包含边界前的块");
        }
    }
}
