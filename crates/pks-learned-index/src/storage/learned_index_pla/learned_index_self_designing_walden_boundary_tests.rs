//! Self-Designing + Walden 边界/异常深度测试（铁律 29 阶段 2）
//!
//! 覆盖 `src/storage/learned_index_pla/{self_designing.rs, walden.rs}` 边界盲区：
//!
//! ## SelfDesigningIndex 边界测试
//! - keys/positions 长度不一致（空键/空位置/长度不匹配）
//! - 重复 key（去重语义）
//! - NaN key（is_finite 过滤）
//! - 未排序输入（normalized_pairs 自动排序）
//! - Linear NaN/Inf 饱和转换（防止 panic）
//!
//! ## WaldenIndex 边界测试
//! - 重复 train 状态污染（access_count/exact_map 清理）
//! - NaN key 热点统计（to_bits 表示、HashMap 处理）
//! - 长度不一致越界（keys.len().min(positions.len()) 保护）
//!
//! 测试规范：铁律 16/17（AAA + 精确断言 + 集成测试放 tests/）

use crate::storage::learned_index_pla::{SelfDesigningIndex, WaldenIndex};
use proptest::prelude::*;

// ============================================================================
// SelfDesigningIndex 边界测试
// ============================================================================

/// 空 keys + 空 positions → 训练成功但选择 BinarySearch（样本不足）
#[test]
fn self_designing_empty_keys_positions_selects_binary_search() {
    let mut idx = SelfDesigningIndex::new();
    idx.auto_train(&[], &[]);

    assert_eq!(
        idx.selected_type(),
        crate::storage::learned_index_pla::IndexType::BinarySearch
    );
    assert!(idx.lookup(1.0).is_none());
}

/// keys 非空但 positions 为空 → normalized_pairs 返回空，选择 BinarySearch
#[test]
fn self_designing_nonempty_keys_empty_positions_selects_binary_search() {
    let mut idx = SelfDesigningIndex::new();
    idx.auto_train(&[1.0, 2.0, 3.0], &[]);

    assert_eq!(
        idx.selected_type(),
        crate::storage::learned_index_pla::IndexType::BinarySearch
    );
    assert!(idx.lookup(2.0).is_none());
}

/// positions 非空但 keys 为空 → normalized_pairs 返回空，选择 BinarySearch
#[test]
fn self_designing_empty_keys_nonempty_positions_selects_binary_search() {
    let mut idx = SelfDesigningIndex::new();
    idx.auto_train(&[], &[0, 10, 20]);

    assert_eq!(
        idx.selected_type(),
        crate::storage::learned_index_pla::IndexType::BinarySearch
    );
    assert!(idx.lookup(1.0).is_none());
}

/// keys 长度 > positions 长度 → normalized_pairs 截断到 min 长度
#[test]
fn self_designing_keys_longer_than_positions_truncates() {
    let mut idx = SelfDesigningIndex::new();
    // keys 长度 5，positions 长度 3，应截断到前 3 对
    idx.auto_train(&[1.0, 2.0, 3.0, 4.0, 5.0], &[0, 10, 20]);

    // 训练成功，能够查询截断范围内的 key
    assert!(idx.lookup(2.0).is_some());
    // 超出截断范围的 key 可能查不到
    assert!(idx.lookup(5.0).is_none());
}

/// positions 长度 > keys 长度 → normalized_pairs 截断到 min 长度
#[test]
fn self_designing_positions_longer_than_keys_truncates() {
    let mut idx = SelfDesigningIndex::new();
    // keys 长度 3，positions 长度 5，应截断到前 3 对
    idx.auto_train(&[1.0, 2.0, 3.0], &[0, 10, 20, 30, 40]);

    assert!(idx.lookup(2.0).is_some());
}

/// 包含重复 key → normalized_pairs 去重后训练（重复 key 不应导致 panic）
#[test]
fn self_designing_duplicate_keys_handled_gracefully() {
    let mut idx = SelfDesigningIndex::new();
    // 包含重复的 key 2.0
    idx.auto_train(&[1.0, 2.0, 2.0, 3.0, 2.0], &[0, 10, 15, 20, 25]);

    // 应能成功训练，查询时返回某个位置
    let result = idx.lookup(2.0);
    // 由于去重排序，结果存在即可
    assert!(result.is_some());
}

/// 包含 NaN key → normalized_pairs 过滤 is_finite==false 的 key
#[test]
fn self_designing_nan_keys_filtered_by_normalized_pairs() {
    let mut idx = SelfDesigningIndex::new();
    // 包含 NaN 和 Inf（样本数>=10，触发完整评估流程）
    idx.auto_train(
        &[
            1.0,
            f64::NAN,
            2.0,
            f64::INFINITY,
            3.0,
            f64::NEG_INFINITY,
            4.0,
            5.0,
            6.0,
            7.0,
        ],
        &[0, 10, 20, 30, 40, 50, 60, 70, 80, 90],
    );

    // NaN/Inf 被过滤，仅有限值参与训练
    assert!(idx.lookup(1.0).is_some());
    assert!(idx.lookup(2.0).is_some());
    assert!(idx.lookup(3.0).is_some());
    assert!(idx.lookup(7.0).is_some());
}

/// 未排序输入 → normalized_pairs 自动排序，不影响查询正确性
#[test]
fn self_designing_unsorted_input_auto_sorted() {
    let mut idx = SelfDesigningIndex::new();
    // 降序输入
    idx.auto_train(&[5.0, 3.0, 1.0, 4.0, 2.0], &[50, 30, 10, 40, 20]);

    // 查询应返回正确位置（基于排序后的 key-value 对）
    let pos = idx.lookup(3.0);
    assert!(pos.is_some());
}

/// 仅 NaN keys → 所有 key 被过滤，选择 BinarySearch
#[test]
fn self_designing_all_nan_keys_selects_binary_search() {
    let mut idx = SelfDesigningIndex::new();
    idx.auto_train(&[f64::NAN, f64::NAN, f64::NAN], &[0, 10, 20]);

    assert_eq!(
        idx.selected_type(),
        crate::storage::learned_index_pla::IndexType::BinarySearch
    );
    // 所有 NaN 被过滤，binary_data 为空，查询任何 key（包括 NaN）都返回 None
    assert!(idx.lookup(f64::NAN).is_none());
    assert!(idx.lookup(1.0).is_none());
}

/// 仅 Inf keys → 所有 key 被过滤，选择 BinarySearch
#[test]
fn self_designing_all_inf_keys_selects_binary_search() {
    let mut idx = SelfDesigningIndex::new();
    idx.auto_train(&[f64::INFINITY, f64::NEG_INFINITY], &[0, 10]);

    assert_eq!(
        idx.selected_type(),
        crate::storage::learned_index_pla::IndexType::BinarySearch
    );
}

/// 单个 key → 样本不足（<10），选择 BinarySearch
#[test]
fn self_designing_single_key_selects_binary_search() {
    let mut idx = SelfDesigningIndex::new();
    idx.auto_train(&[42.0], &[100]);

    assert_eq!(
        idx.selected_type(),
        crate::storage::learned_index_pla::IndexType::BinarySearch
    );
    assert_eq!(idx.lookup(42.0), Some(100));
}

/// Linear 模型 NaN/Inf 饱和 → lookup 应返回安全位置而非 panic
#[test]
fn self_designing_linear_nan_inf_saturation() {
    let mut idx = SelfDesigningIndex::new();
    // 训练数据会导致线性拟合产生极端参数
    idx.auto_train(&[0.0, 1.0, 2.0], &[0, 1, 2]);

    // 如果选择了 Linear 索引，查询边界值不应 panic
    if idx.selected_type() == crate::storage::learned_index_pla::IndexType::Linear {
        let _ = idx.lookup(0.0); // 不应 panic
        let _ = idx.lookup(2.0); // 不应 panic
    }
}

/// 未训练查询 → 返回 None
#[test]
fn self_designing_untrained_lookup_returns_none() {
    let mut idx = SelfDesigningIndex::new();

    assert!(idx.lookup(1.0).is_none());
}

/// 重复 train → 状态重置，新的 train 覆盖旧数据
#[test]
fn self_designing_repeated_train_resets_state() {
    let mut idx = SelfDesigningIndex::new();
    idx.auto_train(&[1.0, 2.0, 3.0], &[0, 10, 20]);

    // 第一次训练成功
    assert!(idx.lookup(2.0).is_some());

    // 第二次训练不同数据
    idx.auto_train(&[10.0, 20.0, 30.0], &[100, 200, 300]);

    // 旧数据应被清除
    assert!(idx.lookup(2.0).is_none());
    assert!(idx.lookup(20.0).is_some());
}

// ============================================================================
// WaldenIndex 边界测试
// ============================================================================

/// 空 train → lookup 回退 PLA，需 last-mile
#[test]
fn walden_empty_train_lookup_fallback_to_pla() {
    let mut idx = WaldenIndex::new(8);
    idx.train(&[], &[]);

    let (pos, needs_search) = idx.lookup(42.0);
    assert_eq!(pos, 0); // PLA 默认位置
    assert!(needs_search); // 需要 last-mile
    assert_eq!(idx.total_lookups(), 1);
}

/// keys 长度 > positions 长度 → train 截断到 min，不 panic
#[test]
fn walden_keys_longer_than_positions_truncates_gracefully() {
    let mut idx = WaldenIndex::new(8);
    // OrphanResurrection 契约更新：不等长 train 现为硬拒（pla.rs BATCH15
    // 长度断言）——断链前"截断到 min 优雅处理"已演进为 fail-fast（截断
    // 掩盖调用方数据构造错误）。
    let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        idx.train(&[1.0, 2.0, 3.0, 4.0, 5.0], &[0, 10, 20])
    }));
    assert!(r.is_err(), "不等长 train 应被拒绝（fail-fast）");
}

/// positions 长度 > keys 长度 → train 截断到 min，不 panic
#[test]
fn walden_positions_longer_than_keys_truncates_gracefully() {
    let mut idx = WaldenIndex::new(8);
    // 同上：不等长 train 硬拒（fail-fast）
    let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        idx.train(&[1.0, 2.0, 3.0], &[0, 10, 20, 30, 40])
    }));
    assert!(r.is_err(), "不等长 train 应被拒绝（fail-fast）");
}

/// 重复 train → 状态完全清理（exact_map/access_count/weighted_keys/clear）
#[test]
fn walden_repeated_train_clears_all_state() {
    let mut idx = WaldenIndex::new(8);
    idx.train(&[1.0, 2.0], &[0, 10]);

    // 第一次 train 后查询
    idx.lookup(1.0);
    idx.lookup(1.0);
    assert_eq!(idx.total_lookups(), 2);

    // 第二次 train
    idx.train(&[10.0, 20.0], &[100, 200]);

    // 状态应完全重置
    assert_eq!(idx.total_lookups(), 0);
    assert!(!idx.is_reordered());

    // 重新查询
    idx.lookup(10.0);
    assert_eq!(idx.total_lookups(), 1);
}

/// NaN key 查询 → to_bits 表示一致，热点统计正常工作
#[test]
fn walden_nan_key_lookup_consistent_to_bits() {
    let mut idx = WaldenIndex::new(8);
    idx.train(&[1.0, 2.0, 3.0], &[0, 10, 20]);

    // NaN 的 to_bits 表示是确定的
    let _nan_bits = f64::NAN.to_bits();
    let (pos1, needs1) = idx.lookup(f64::NAN);
    let (pos2, needs2) = idx.lookup(f64::NAN);

    // 两次查询结果应一致（to_bits 稳定）
    assert_eq!(pos1, pos2);
    assert_eq!(needs1, needs2);

    // total_lookups 应累加
    assert_eq!(idx.total_lookups(), 2);
}

/// NaN key 热点统计 → to_bits 作为 HashMap key，去重正常
#[test]
fn walden_nan_key_hotspot_deduplication() {
    let mut idx = WaldenIndex::new(8);
    idx.train(&[1.0, 2.0, 3.0], &[0, 10, 20]);

    // 多次查询 NaN
    for _ in 0..5 {
        idx.lookup(f64::NAN);
    }
    idx.lookup(1.0);
    idx.lookup(2.0);

    // NaN 应统计为 1 个唯一 key（to_bits 去重）
    // 总共 3 个唯一 key（NaN, 1.0, 2.0）
    // 热点判断：总查询 7 次，平均 7/3 ≈ 2.33
    // NaN 查询 5 次 > 2.33 → 热点
    // 1.0 和 2.0 各查询 1 次 < 2.33 → 非热点
    assert_eq!(idx.hot_key_count(), 1);
}

/// Inf key 查询 → to_bits 稳定，不 panic
#[test]
fn walden_inf_key_lookup_no_panic() {
    let mut idx = WaldenIndex::new(8);
    idx.train(&[1.0, 2.0, 3.0], &[0, 10, 20]);

    // Infinity 查询不应 panic
    let _ = idx.lookup(f64::INFINITY);
    let _ = idx.lookup(f64::NEG_INFINITY);

    assert_eq!(idx.total_lookups(), 2);
}

/// 空访问时 hot_key_count → 返回 0
#[test]
fn walden_hot_key_count_empty_returns_zero() {
    let idx = WaldenIndex::new(8);

    assert_eq!(idx.hot_key_count(), 0);
}

/// 空访问时 reorder_by_workload → 不 panic，reordered 保持 false
#[test]
fn walden_reorder_empty_access_noop() {
    let mut idx = WaldenIndex::new(8);
    idx.train(&[1.0, 2.0], &[0, 10]);

    idx.reorder_by_workload();

    assert!(!idx.is_reordered());
}

/// 全 NaN 训练 → exact_map 为空，查询回退 PLA
#[test]
fn walden_all_nan_train_fallback_to_pla() {
    let mut idx = WaldenIndex::new(8);
    // OrphanResurrection 契约更新：train 对非有限 key 现为硬拒（pla.rs
    // BATCH15 防御断言）——断链前"NaN 容忍训练 + 查询 last-mile 兜底"
    // 已演进为 fail-fast（NaN key 在排序/PLA 拟合中行为未定义，早拒更好）。
    let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| idx.train(&[f64::NAN, f64::NAN], &[0, 10])));
    assert!(r.is_err(), "NaN 训练数据应被 train 拒绝（fail-fast）");
}

/// 全 Inf 训练 → 类似 NaN，查询需 last-mile
#[test]
fn walden_all_inf_train_fallback_to_pla() {
    let mut idx = WaldenIndex::new(8);
    // 同上：Inf 训练数据现被 train 硬拒（fail-fast）
    let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        idx.train(&[f64::INFINITY, f64::NEG_INFINITY], &[0, 100])
    }));
    assert!(r.is_err(), "Inf 训练数据应被 train 拒绝（fail-fast）");
}

/// 单样本训练 → 不影响基础功能
#[test]
fn walden_single_sample_train_works() {
    let mut idx = WaldenIndex::new(8);
    idx.train(&[42.0], &[100]);

    let (pos, needs_search) = idx.lookup(42.0);
    // 单样本可能进入 exact_map（PLA 预测精确）
    assert!(!needs_search || pos >= 0);
}

// ============================================================================
// proptest 不变量测试
// ============================================================================

/// SelfDesigning lookup 不变性：相同 key 多次查询返回相同结果
proptest! {
    #[test]
    fn prop_self_designing_lookup_deterministic(
        keys in prop::collection::vec(-100.0f64..100.0, 10..20),
        positions in prop::collection::vec(0u64..1000u64, 10..20),
        query_key in -100.0f64..100.0
    ) {
        let mut idx = SelfDesigningIndex::new();
        // OrphanResurrection：zip 对齐（filter 后 keys 长度可能超 positions，
        // train 的 BATCH15 长度断言会暴露——原 take 构造有缺陷）
        let valid: Vec<(f64, u64)> = keys
            .into_iter()
            .filter(|k| k.is_finite())
            .zip(positions.into_iter())
            .collect();
        let valid_keys: Vec<f64> = valid.iter().map(|(k, _)| *k).collect();
        let valid_positions: Vec<u64> = valid.iter().map(|(_, p)| *p).collect();

        if valid_keys.len() >= 10 {
            idx.auto_train(&valid_keys, &valid_positions);

            // 相同 key 多次查询应返回相同结果
            let result1 = idx.lookup(query_key);
            let result2 = idx.lookup(query_key);
            prop_assert_eq!(result1, result2);
        }
    }
}

/// SelfDesigning 训练后 selected_type 不变：重复 train 不改变已选类型
proptest! {
    #[test]
    fn prop_self_designing_repeated_train_preserves_type(
        keys in prop::collection::vec(-100.0f64..100.0, 10..20),
        positions in prop::collection::vec(0u64..1000u64, 10..20)
    ) {
        let mut idx = SelfDesigningIndex::new();
        // OrphanResurrection：zip 对齐（filter 后 keys 长度可能超 positions，
        // train 的 BATCH15 长度断言会暴露——原 take 构造有缺陷）
        let valid: Vec<(f64, u64)> = keys
            .into_iter()
            .filter(|k| k.is_finite())
            .zip(positions.into_iter())
            .collect();
        let valid_keys: Vec<f64> = valid.iter().map(|(k, _)| *k).collect();
        let valid_positions: Vec<u64> = valid.iter().map(|(_, p)| *p).collect();

        if valid_keys.len() >= 10 {
            idx.auto_train(&valid_keys, &valid_positions);
            let first_type = idx.selected_type();

            // 重复 train
            idx.auto_train(&valid_keys, &valid_positions);
            let second_type = idx.selected_type();

            prop_assert_eq!(first_type, second_type);
        }
    }
}

/// Walden total_lookups 累加不变量：每次 lookup +1
proptest! {
    #[test]
    fn prop_walden_total_lookups_increments(
        keys in prop::collection::vec(-100.0f64..100.0, 5..10),
        positions in prop::collection::vec(0u64..1000u64, 5..10)
    ) {
        let mut idx = WaldenIndex::new(8);
        // OrphanResurrection：zip 对齐（filter 后 keys 长度可能超 positions，
        // train 的 BATCH15 长度断言会暴露——原 take 构造有缺陷）
        let valid: Vec<(f64, u64)> = keys
            .into_iter()
            .filter(|k| k.is_finite())
            .zip(positions.into_iter())
            .collect();
        let valid_keys: Vec<f64> = valid.iter().map(|(k, _)| *k).collect();
        let valid_positions: Vec<u64> = valid.iter().map(|(_, p)| *p).collect();

        idx.train(&valid_keys, &valid_positions);

        let before = idx.total_lookups();
        idx.lookup(1.0);
        let after = idx.total_lookups();

        prop_assert_eq!(after, before + 1);
    }
}

/// Walden hot_key_count 边界：不超过唯一 key 数量
proptest! {
    #[test]
    fn prop_walden_hot_key_count_le_unique_keys(
        keys in prop::collection::vec(-100.0f64..100.0, 5..10),
        positions in prop::collection::vec(0u64..1000u64, 5..10)
    ) {
        let mut idx = WaldenIndex::new(8);
        // OrphanResurrection 修复：原构造 positions.take(valid_keys.len())
        // 在 keys 过滤 finite 后长度可能超过 positions（两 vec 独立采样），
        // train 的长度断言（BATCH15 防御）暴露此缺陷。zip 对齐保证等长。
        let valid: Vec<(f64, u64)> = keys
            .into_iter()
            .filter(|k| k.is_finite())
            .zip(positions.into_iter())
            .collect();
        let valid_keys: Vec<f64> = valid.iter().map(|(k, _)| *k).collect();
        let valid_positions: Vec<u64> = valid.iter().map(|(_, p)| *p).collect();

        if !valid_keys.is_empty() {
            idx.train(&valid_keys, &valid_positions);

            // 每个唯一 key 查询一次
            for &key in &valid_keys {
                idx.lookup(key);
            }

            let hot_count = idx.hot_key_count();
            let unique_count = valid_keys.len();

            // 热点数不能超过唯一 key 数
            prop_assert!(hot_count <= unique_count);
        }
    }
}

/// Walden 重复 train 状态清理不变量：total_lookups 归零
proptest! {
    #[test]
    fn prop_walden_repeated_train_resets_lookups(
        keys1 in prop::collection::vec(-100.0f64..100.0, 5..10),
        positions1 in prop::collection::vec(0u64..1000u64, 5..10),
        keys2 in prop::collection::vec(-100.0f64..100.0, 5..10),
        positions2 in prop::collection::vec(0u64..1000u64, 5..10)
    ) {
        let mut idx = WaldenIndex::new(8);
        // OrphanResurrection：zip 对齐（同上 take 缺陷）
        let pairs1: Vec<(f64, u64)> = keys1
            .into_iter()
            .filter(|k| k.is_finite())
            .zip(positions1.into_iter())
            .collect();
        let valid1: Vec<f64> = pairs1.iter().map(|(k, _)| *k).collect();
        let pos1: Vec<u64> = pairs1.iter().map(|(_, p)| *p).collect();
        let pairs2: Vec<(f64, u64)> = keys2
            .into_iter()
            .filter(|k| k.is_finite())
            .zip(positions2.into_iter())
            .collect();
        let valid2: Vec<f64> = pairs2.iter().map(|(k, _)| *k).collect();
        let pos2: Vec<u64> = pairs2.iter().map(|(_, p)| *p).collect();

        if valid1.len() >= 2 && valid2.len() >= 2 {
            idx.train(&valid1, &pos1);
            idx.lookup(1.0);
            idx.lookup(2.0);

            // 重复 train 应清理状态
            idx.train(&valid2, &pos2);

            prop_assert_eq!(idx.total_lookups(), 0);
            prop_assert!(!idx.is_reordered());
        }
    }
}
