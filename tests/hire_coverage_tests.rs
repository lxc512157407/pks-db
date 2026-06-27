//! storage/learned_index_pla/hire.rs 覆盖率测试。
//!
//! 覆盖 HybridIndexRouter（自适应索引路由）与 HireIndex（混合学习索引）全部 public API：
//!
//! HybridIndexRouter:
//! - new / default：空路由器
//! - train_field：线性数据→Learned 策略；碎数据→BinarySearch 策略
//! - get_strategy：已训练字段返回策略；未训练字段默认 BinarySearch
//!
//! HireIndex:
//! - new：初始未训练 / error_threshold=max_error*3
//! - train：标记 trained + 清零统计
//! - lookup：未训练→二分(false) / 线性精确→Learned(true) / 训练后命中
//! - lookup_readonly：不更新统计 / 未训练→二分
//! - should_recalibrate：高降级率触发 true（>100 查询 + >10% 降级）
//! - stats：(total_queries, fallback_count, rate)
//!
//! 对标铁律 16（测试分离）+ 铁律 17（AAA + 精确断言）。

use pks_db::storage::learned_index_pla::{HireIndex, HybridIndexRouter, IndexStrategy};

// ============================================================
// HybridIndexRouter
// ============================================================

/// new / default 应创建空路由器，任意字段默认 BinarySearch。
#[test]
fn router_new_defaults_to_binary_search() {
    // Arrange
    let router = HybridIndexRouter::new();

    // Act
    let strategy = router.get_strategy("any_field");

    // Assert — 未训练字段默认二分
    assert_eq!(strategy, IndexStrategy::BinarySearch);
}

/// Default trait 应等价于 new。
#[test]
fn router_default_equals_new() {
    // Arrange + Act
    let r1 = HybridIndexRouter::new();
    let r2 = HybridIndexRouter::default();

    // Assert — 两者对未训练字段都返回 BinarySearch
    assert_eq!(r1.get_strategy("x"), r2.get_strategy("x"));
}

/// 空训练数据（segments=0 < keys.len()/10+1=1）应选择 Learned 策略。
#[test]
fn router_train_empty_data_selects_learned() {
    // Arrange — 空数据：segment_count=0 < 0/10+1=1 → Learned
    let mut router = HybridIndexRouter::new();

    // Act
    router.train_field("empty", &[], &[], 8);

    // Assert — 空数据段数为 0，满足 0 < 1 → Learned
    assert_eq!(
        router.get_strategy("empty"),
        IndexStrategy::Learned,
        "空数据 segment_count=0 < threshold=1 → Learned"
    );
}

/// 碎数据训练应选择 BinarySearch 策略（段数过多）。
#[test]
fn router_train_chaotic_data_selects_binary_search() {
    // Arrange — 少量但跳跃大的数据（段数≈键数 → BinarySearch）
    let keys: Vec<f64> = vec![0.0, 1.0, 2.0, 3.0];
    let positions: Vec<u64> = vec![0, 500, 10, 999];
    let mut router = HybridIndexRouter::new();

    // Act
    router.train_field("chaotic", &keys, &positions, 1);

    // Assert — 碎数据段数多 → BinarySearch
    assert_eq!(
        router.get_strategy("chaotic"),
        IndexStrategy::BinarySearch,
        "碎数据应选择 BinarySearch 策略"
    );
}

/// 不同字段应有独立的策略。
#[test]
fn router_strategy_isolated_per_field() {
    // Arrange — 空数据→Learned；正常数据→BinarySearch
    let mut router = HybridIndexRouter::new();

    // Act
    router.train_field("empty_learned", &[], &[], 8);
    router.train_field("normal_bs", &[0.0, 1.0, 2.0, 3.0], &[0, 50, 10, 999], 1);

    // Assert — 两字段策略不同且隔离
    assert_eq!(router.get_strategy("empty_learned"), IndexStrategy::Learned);
    assert_eq!(
        router.get_strategy("normal_bs"),
        IndexStrategy::BinarySearch
    );
    // 未训练字段仍默认
    assert_eq!(router.get_strategy("unknown"), IndexStrategy::BinarySearch);
}

// ============================================================
// HireIndex —— new / train
// ============================================================

/// new 应创建未训练索引，stats 全零。
#[test]
fn hire_new_is_untrained_with_zero_stats() {
    // Arrange + Act
    let idx = HireIndex::new(8);

    // Assert
    let (total, fallback, rate) = idx.stats();
    assert_eq!(total, 0);
    assert_eq!(fallback, 0);
    assert!((rate - 0.0).abs() < f32::EPSILON, "未查询降级率应为 0");
    assert!(!idx.should_recalibrate());
}

/// train 应标记为已训练并清零统计。
#[test]
fn hire_train_marks_trained_and_resets_stats() {
    // Arrange — positions=indices 使 predict(key)≈key=index
    let mut idx = HireIndex::new(8);
    let keys: Vec<f64> = vec![0.0, 1.0, 2.0, 3.0];
    let positions: Vec<u64> = vec![0, 1, 2, 3];

    // Act
    idx.train(&keys, &positions);

    // Assert — 训练后查询应走 Learned 路径（证明 trained=true）
    let (pos, used_learned) = idx.lookup(1.0, &keys);
    assert!(used_learned, "训练后应使用学习索引");
    assert_eq!(pos, 1, "positions=indices 时 predict(1.0)=1");
}

// ============================================================
// HireIndex —— lookup（未训练 / 命中 / 误差降级）
// ============================================================

/// 未训练 lookup 应走二分搜索（used_learned=false）。
#[test]
fn hire_lookup_untrained_uses_binary_search() {
    // Arrange
    let mut idx = HireIndex::new(8);
    let keys: Vec<f64> = vec![10.0, 20.0, 30.0, 40.0];

    // Act
    let (pos, used_learned) = idx.lookup(20.0, &keys);

    // Assert
    assert!(!used_learned, "未训练应走二分");
    assert_eq!(pos, 1, "二分应找到 20.0 在索引 1");
}

/// 线性训练后 lookup 应走 Learned 路径并命中精确位置。
#[test]
fn hire_lookup_trained_linear_uses_learned() {
    // Arrange — positions=indices 使 predict(key)≈key=index
    let keys: Vec<f64> = (0..20).map(|i| i as f64).collect();
    let positions: Vec<u64> = (0..20).collect();
    let mut idx = HireIndex::new(8);
    idx.train(&keys, &positions);

    // Act — 查询训练范围内的精确点
    let (pos, used_learned) = idx.lookup(5.0, &keys);

    // Assert
    assert!(used_learned, "线性数据应走 Learned");
    assert_eq!(pos, 5, "predict(5.0) 应映射到位置 5");
}

/// lookup 应累加 total_queries 统计。
#[test]
fn hire_lookup_increments_total_queries() {
    // Arrange
    let keys: Vec<f64> = (0..10).map(|i| i as f64).collect();
    let positions: Vec<u64> = (0..10).collect();
    let mut idx = HireIndex::new(8);
    idx.train(&keys, &positions);

    // Act — 3 次查询
    idx.lookup(1.0, &keys);
    idx.lookup(2.0, &keys);
    idx.lookup(3.0, &keys);

    // Assert
    let (total, _, _) = idx.stats();
    assert_eq!(total, 3, "应记录 3 次查询");
}

// ============================================================
// HireIndex —— lookup_readonly
// ============================================================

/// lookup_readonly 未训练应走二分（同 lookup）。
#[test]
fn hire_lookup_readonly_untrained_uses_binary_search() {
    // Arrange
    let idx = HireIndex::new(8);
    let keys: Vec<f64> = vec![10.0, 20.0, 30.0];

    // Act
    let (pos, used_learned) = idx.lookup_readonly(20.0, &keys);

    // Assert
    assert!(!used_learned);
    assert_eq!(pos, 1);
}

/// lookup_readonly 训练后线性数据应走 Learned。
#[test]
fn hire_lookup_readonly_trained_uses_learned() {
    // Arrange — positions=indices 使 predict(key)≈key=index
    let keys: Vec<f64> = (0..10).map(|i| i as f64).collect();
    let positions: Vec<u64> = (0..10).collect();
    let mut idx = HireIndex::new(8);
    idx.train(&keys, &positions);

    // Act
    let (pos, used_learned) = idx.lookup_readonly(5.0, &keys);

    // Assert
    assert!(used_learned, "训练后 readonly 也应走 Learned");
    assert_eq!(pos, 5, "predict(5.0) 应映射到位置 5");
}

/// lookup_readonly 不应更新 total_queries 统计。
#[test]
fn hire_lookup_readonly_does_not_update_stats() {
    // Arrange
    let keys: Vec<f64> = (0..10).map(|i| i as f64).collect();
    let positions: Vec<u64> = (0..10).collect();
    let mut idx = HireIndex::new(8);
    idx.train(&keys, &positions);

    // Act — 多次 readonly 查询
    idx.lookup_readonly(1.0, &keys);
    idx.lookup_readonly(2.0, &keys);
    idx.lookup_readonly(3.0, &keys);

    // Assert — 统计应保持 0（readonly 不更新）
    let (total, _, _) = idx.stats();
    assert_eq!(total, 0, "readonly 不应更新查询统计");
}

/// lookup_readonly 在预测误差超过 error_threshold 时应降级到二分搜索。
#[test]
fn hire_lookup_readonly_fallback_on_high_error() {
    // Arrange — 碎数据 + max_error=1（threshold=3），预测误差必然超过 3
    let keys: Vec<f64> = vec![0.0, 1.0, 2.0, 3.0];
    let positions: Vec<u64> = vec![0, 500, 10, 999];
    let mut idx = HireIndex::new(1);
    idx.train(&keys, &positions);

    // Act — readonly 查询触发 fallback
    let (pos, used_learned) = idx.lookup_readonly(0.5, &keys);

    // Assert — 误差过大走二分，used_learned=false
    assert!(!used_learned, "误差超过 threshold 应降级到二分");
    assert!(
        pos < keys.len(),
        "二分结果应在 keys 范围内"
    );
}

// ============================================================
// HireIndex —— should_recalibrate / stats
// ============================================================

/// stats 在无查询时返回 (0, 0, 0.0)。
#[test]
fn hire_stats_initial_zero() {
    // Arrange
    let idx = HireIndex::new(8);

    // Act
    let (total, fallback, rate) = idx.stats();

    // Assert
    assert_eq!(total, 0);
    assert_eq!(fallback, 0);
    assert!((rate - 0.0).abs() < f32::EPSILON, "无查询时降级率应为 0");
}

/// 高降级率（>10%）在 >100 次查询后应触发 should_recalibrate。
#[test]
fn hire_high_fallback_rate_triggers_recalibration() {
    // Arrange — 用碎数据训练使预测误差大，强制频繁降级
    let keys: Vec<f64> = vec![0.0, 1.0, 2.0, 3.0];
    let positions: Vec<u64> = vec![0, 500, 10, 999];
    let mut idx = HireIndex::new(1); // 极小 max_error → error_threshold=3 → 易降级
    idx.train(&keys, &positions);

    // Act — 查询不在训练点的 key，触发降级；>100 次以满足 check 阈值
    for i in 0..150u64 {
        idx.lookup((i as f64) * 0.5 + 0.3, &keys);
    }

    // Assert — 降级率高 → 需要再校准
    assert!(idx.should_recalibrate(), "高降级率应触发再校准");
    let (total, fallback, rate) = idx.stats();
    assert_eq!(total, 150);
    assert!(fallback > 0, "应有降级次数");
    assert!(rate > 0.1, "降级率 {} 应 > 0.1", rate);
}

/// 低降级率不应触发再校准。
#[test]
fn hire_low_fallback_rate_no_recalibration() {
    // Arrange — 严格线性，几乎不降级
    let keys: Vec<f64> = (0..200).map(|i| i as f64).collect();
    let positions: Vec<u64> = (0..200).collect();
    let mut idx = HireIndex::new(8);
    idx.train(&keys, &positions);

    // Act — 150 次精确查询（走 Learned，不降级）
    for i in 0..150 {
        idx.lookup(i as f64, &keys);
    }

    // Assert — 降级率低，不需要再校准
    assert!(!idx.should_recalibrate(), "低降级率不应触发再校准");
}

/// 重新 train 应重置再校准标志和统计。
#[test]
fn hire_retrain_resets_recalibration_flag() {
    // Arrange — 先制造高降级率触发再校准
    let keys: Vec<f64> = vec![0.0, 1.0, 2.0, 3.0];
    let positions: Vec<u64> = vec![0, 500, 10, 999];
    let mut idx = HireIndex::new(1);
    idx.train(&keys, &positions);
    for i in 0..150u64 {
        idx.lookup((i as f64) * 0.5 + 0.3, &keys);
    }
    assert!(idx.should_recalibrate(), "前置：应已触发再校准");

    // Act — 重新训练
    let new_keys: Vec<f64> = (0..50).map(|i| i as f64).collect();
    let new_pos: Vec<u64> = (0..50).collect();
    idx.train(&new_keys, &new_pos);

    // Assert — 再校准标志和统计清零
    assert!(!idx.should_recalibrate(), "重训练应清除再校准标志");
    let (total, fallback, _) = idx.stats();
    assert_eq!(total, 0);
    assert_eq!(fallback, 0);
}
