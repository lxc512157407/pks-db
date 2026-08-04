//! ALT-Index 边界值和异常值测试 - 验证发现的潜在bug
//!
//! 针对以下发现的bug创建专项测试：
//! - CRITICAL-2: gpl.rs from_two_points 溢出问题
//! - CRITICAL-3: gpl.rs emit_segment off-by-one 问题
//! - MAJOR-4: index/ops.rs build() 数据丢失风险
//! - MAJOR-6: gpl.rs 数值精度丢失问题

use crate::storage::alt_index::gpl::{LinearSegment, gpl_segment};
use crate::storage::alt_index::{AltIndex, AltIndexConfig};

/// CRITICAL-2: 测试 from_two_points 在 i64 极值时的溢出
#[test]
fn test_linear_segment_from_two_points_overflow() {
    // 正常情况：范围不溢出
    let seg = LinearSegment::from_two_points(0, 0, 100, 10);
    assert_eq!(seg.start_key, 0);
    assert_eq!(seg.end_key, 100);

    // 边界情况：i64::MIN 到 -1
    // end_key - start_key = -1 - i64::MIN = -1 - (-9223372036854775808) = 9223372036854775807
    // 这个值在 i64 范围内，不会溢出
    let seg = LinearSegment::from_two_points(i64::MIN, 0, -1, 10);
    // 应该成功创建，不应该 panic
    assert!(seg.slope >= 0.0 || seg.slope <= 0.0); // 只要不 NaN 就好

    // 边界情况：i64::MIN 到 i64::MAX
    // end_key - start_key = i64::MAX - i64::MIN
    // 这会溢出！i64::MAX - i64::MIN = 9223372036854775807 - (-9223372036854775808) = 溢出
    let seg = LinearSegment::from_two_points(i64::MIN, 0, i64::MAX, 10);
    // 由于溢出，key_range 会变成一个很小的值或负值，导致斜率错误
    // 这个测试验证当前实现的行为
    println!("i64::MIN to i64::MAX slope: {}", seg.slope);
}

/// CRITICAL-2: 测试相等键的情况（除零风险）
#[test]
fn test_linear_segment_equal_keys() {
    // 当 start_key == end_key 时，key_range = 0
    let seg = LinearSegment::from_two_points(100, 0, 100, 0);
    assert_eq!(seg.start_key, 100);
    assert_eq!(seg.end_key, 100);
    // 当 key_range = 0 时，slope 应该是 0.0
    assert_eq!(seg.slope, 0.0);

    // 相等键但位置不同 - 这是数学上未定义的情况
    // 当前实现返回 slope = 0.0，但位置不同是矛盾的
    let seg = LinearSegment::from_two_points(100, 0, 100, 100);
    assert_eq!(seg.slope, 0.0);
    // 这个情况下预测应该始终返回 intercept
    assert_eq!(seg.predict(100), 0);
}

/// MAJOR-6: 测试 predict 在大值时的精度丢失
#[test]
fn test_linear_segment_predict_large_values() {
    let seg = LinearSegment::from_two_points(0, 0, 1000, 10000);

    // 正常预测
    let pred = seg.predict(500);
    assert_eq!(pred, 5000); // 中间值

    // 大键值预测
    let large_key = 1_000_000_000;
    let pred = seg.predict(large_key);
    // 预测值可能溢出或精度丢失，但应该不会 panic
    println!("Large key prediction: {}", pred);

    // 负键值
    let seg2 = LinearSegment::from_two_points(-1000, 0, 0, 1000);
    let pred = seg2.predict(-500);
    assert_eq!(pred, 500); // 中间值

    // 超出范围的负值
    let pred = seg2.predict(-2000);
    // predict 内部有 pos.max(0.0)，负值会被截断为 0
    assert_eq!(pred, 0);
}

/// MAJOR-6: 测试 predict 返回负值的情况
#[test]
fn test_linear_segment_predict_negative_result() {
    // 斜率为负，起点为0
    let seg = LinearSegment::from_two_points(0, 1000, 1000, 0);

    // 在范围内的预测
    let pred = seg.predict(500);
    assert_eq!(pred, 500); // (1000 - 500) = 500

    // 超出范围的预测
    let pred = seg.predict(2000);
    // 预测值会变成负数，但 max(0.0) 会截断为 0
    assert_eq!(pred, 0);

    // 起点为负，斜率为负
    let seg2 = LinearSegment::from_two_points(-1000, 1000, 0, 0);
    let pred = seg2.predict(-500);
    assert_eq!(pred, 500);
}

/// CRITICAL-3: 测试 gpl_segment 在空数据上的行为
#[test]
fn test_gpl_segment_empty_data() {
    let segments = gpl_segment(&[], 10);
    assert_eq!(segments.len(), 0);
}

/// CRITICAL-3: 测试 gpl_segment 在单点数据上的行为
#[test]
fn test_gpl_segment_single_point() {
    let data = [(100, 50)];
    let segments = gpl_segment(&data, 10);
    // 单点应该产生一个段
    assert_eq!(segments.len(), 1);
    assert_eq!(segments[0].start_key, 100);
    assert_eq!(segments[0].end_key, 100);
}

/// MAJOR-4: 测试 AltIndex build() 在数据丢失风险
#[test]
fn test_alt_index_build_data_loss() {
    let config = AltIndexConfig {
        max_error: 10,
        use_art_fallback: true,
    };
    let mut index = AltIndex::new(config);

    // 插入一些数据
    index.insert(1, 100);
    index.insert(2, 200);
    index.insert(3, 300);

    // 查询应该成功
    assert_eq!(index.lookup(1), Some(100));
    assert_eq!(index.lookup(2), Some(200));
    assert_eq!(index.lookup(3), Some(300));

    // 构建（模拟重建）
    index.build();

    // 构建后查询应该仍然成功
    assert_eq!(index.lookup(1), Some(100));
    assert_eq!(index.lookup(2), Some(200));
    assert_eq!(index.lookup(3), Some(300));

    // 在 dirty 状态下插入更多数据
    index.insert(4, 400);

    // 查询新数据
    assert_eq!(index.lookup(4), Some(400));

    // 再次构建
    index.build();

    // 所有数据都应该还在
    assert_eq!(index.lookup(1), Some(100));
    assert_eq!(index.lookup(2), Some(200));
    assert_eq!(index.lookup(3), Some(300));
    assert_eq!(index.lookup(4), Some(400));
}

/// MAJOR-4: 测试并发场景下的数据一致性
#[test]
fn test_alt_index_concurrent_insert_build() {
    let config = AltIndexConfig {
        max_error: 10,
        use_art_fallback: true,
    };
    let mut index = AltIndex::new(config);

    // 插入数据
    for i in 1i64..=100 {
        index.insert(i, (i * 10) as usize);
    }

    // 构建
    index.build();

    // 构建后立即插入（模拟并发）
    index.insert(101, 1010);

    // 所有数据都应该可查询
    for i in 1i64..=101 {
        assert_eq!(
            index.lookup(i),
            Some((i * 10) as usize),
            "Failed for key {}",
            i
        );
    }
}

/// 测试 AltIndex 在空数据上的行为
#[test]
fn test_alt_index_empty_data() {
    let config = AltIndexConfig {
        max_error: 10,
        use_art_fallback: true,
    };
    let mut index = AltIndex::new(config);

    // 空索引查询
    assert_eq!(index.lookup(1), None);

    // 构建空索引
    index.build();

    // 构建后查询仍然应该返回 None
    assert_eq!(index.lookup(1), None);

    // 现在插入数据
    index.insert(1, 100);

    // 查询应该成功
    assert_eq!(index.lookup(1), Some(100));
}

/// 测试 AltIndex 覆盖插入
#[test]
fn test_alt_index_overwrite() {
    let config = AltIndexConfig {
        max_error: 10,
        use_art_fallback: true,
    };
    let mut index = AltIndex::new(config);

    // 插入键值
    index.insert(1, 100);
    assert_eq!(index.lookup(1), Some(100));

    // 覆盖相同的键
    index.insert(1, 200);
    assert_eq!(index.lookup(1), Some(200));

    // 构建后验证
    index.build();
    assert_eq!(index.lookup(1), Some(200));
}

/// 测试 gpl_segment 在大误差容忍度下的行为
#[test]
fn test_gpl_segment_large_max_error() {
    let data = vec![(0, 0), (100, 95), (200, 205), (300, 295), (400, 405)];

    // 小误差容忍度应该产生更多段
    let segments_small = gpl_segment(&data, 5);
    assert!(segments_small.len() > 1);

    // 大误差容忍度应该产生更少的段
    let segments_large = gpl_segment(&data, 100);
    assert!(segments_large.len() <= segments_small.len());
}

/// 测试 LinearSegment predict 在精确键上的行为
#[test]
fn test_linear_segment_predict_exact_keys() {
    let seg = LinearSegment::from_two_points(0, 0, 100, 100);

    // 起点键
    assert_eq!(seg.predict(0), 0);

    // 终点键
    assert_eq!(seg.predict(100), 100);

    // 中间键
    assert_eq!(seg.predict(50), 50);
}

/// 测试 AltIndex 在极端键值上的行为
#[test]
fn test_alt_index_extreme_keys() {
    let config = AltIndexConfig {
        max_error: 10,
        use_art_fallback: true,
    };
    let mut index = AltIndex::new(config);

    // i64 极值
    index.insert(i64::MIN, 1);
    index.insert(i64::MAX, 2);
    index.insert(0, 3);

    // 构建以触发学习型索引
    index.build();

    // 查询应该成功
    assert_eq!(index.lookup(i64::MIN), Some(1));
    assert_eq!(index.lookup(i64::MAX), Some(2));
    assert_eq!(index.lookup(0), Some(3));
}

/// 测试 AltIndex range_query 的基本功能
#[test]
fn test_alt_index_range_query_basic() {
    let config = AltIndexConfig {
        max_error: 10,
        use_art_fallback: true,
    };
    let mut index = AltIndex::new(config);

    // 插入有序数据
    for i in 1i64..=10 {
        index.insert(i, (i * 10) as usize);
    }

    // 范围查询
    let results = index.range_query(3, 7);
    assert_eq!(results.len(), 5);
    assert_eq!(results[0].0, 3);
    assert_eq!(results[4].0, 7);
}

/// 测试 AltIndex range_query 在空范围上的行为
#[test]
fn test_alt_index_range_query_empty() {
    let config = AltIndexConfig {
        max_error: 10,
        use_art_fallback: true,
    };
    let mut index = AltIndex::new(config);

    index.insert(5, 50);

    // 不存在的范围
    let results = index.range_query(10, 20);
    assert_eq!(results.len(), 0);

    // 反向范围（end < start）
    let results = index.range_query(20, 10);
    assert_eq!(results.len(), 0);
}
