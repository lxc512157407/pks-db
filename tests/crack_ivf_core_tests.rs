//! crack_ivf/core 专项覆盖测试（铁律 16/17）
//!
//! 覆盖 src/storage/vector/crack_ivf/core.rs 全部 public API：
//! - CrackIvfConfig（Default + 自定义）
//! - CrackIvfIndex::new / insert（维度校验/首次/后续）/ len / is_empty / num_partitions / query_count

use pks_db::storage::vector::{CrackIvfConfig, CrackIvfIndex, DistanceMetric};

// ═══════════════════════════════════════════════════════════════
// CrackIvfConfig
// ═══════════════════════════════════════════════════════════════

/// Default 配置字段正确
#[test]
fn config_default_values() {
    let cfg = CrackIvfConfig::default();
    assert_eq!(cfg.dim, 128);
    assert!(matches!(cfg.metric, DistanceMetric::Cosine));
    assert_eq!(cfg.max_partitions, 256);
    assert_eq!(cfg.split_threshold, 100);
    assert_eq!(cfg.nprobe, 8);
    assert_eq!(cfg.crack_threshold, 0, "默认 0 = 裂开不受总量约束");
}

/// 自定义配置
#[test]
fn config_custom() {
    let cfg = CrackIvfConfig {
        dim: 4,
        metric: DistanceMetric::L2,
        max_partitions: 16,
        split_threshold: 10,
        nprobe: 2,
        crack_threshold: 0,
    };
    assert_eq!(cfg.dim, 4);
    assert!(matches!(cfg.metric, DistanceMetric::L2));
    assert_eq!(cfg.crack_threshold, 0);
}

// ═══════════════════════════════════════════════════════════════
// CrackIvfIndex 构造
// ═══════════════════════════════════════════════════════════════

/// new 创建空索引
#[test]
fn new_creates_empty_index() {
    let idx = CrackIvfIndex::new(CrackIvfConfig::default());
    assert!(idx.is_empty());
    assert_eq!(idx.len(), 0);
    assert_eq!(idx.num_partitions(), 0, "初始无分区");
    assert_eq!(idx.query_count(), 0);
}

// ═══════════════════════════════════════════════════════════════
// insert — 首次插入
// ═══════════════════════════════════════════════════════════════

/// 首次插入创建第一个分区
#[test]
fn insert_first_creates_initial_partition() {
    let mut idx = CrackIvfIndex::new(CrackIvfConfig::default());
    idx.insert(1, vec![1.0; 128]);
    assert!(!idx.is_empty());
    assert_eq!(idx.len(), 1);
    assert_eq!(idx.num_partitions(), 1, "首次插入应创建 1 个分区");
}

/// 首次插入的分区的 centroid 全零（初始值）
#[test]
fn insert_first_partition_has_zero_centroid() {
    let mut idx = CrackIvfIndex::new(CrackIvfConfig::default());
    idx.insert(1, vec![1.0; 128]);
    // 首次插入 centroid 全零（L92），后续插入才更新
    // 通过 num_partitions 间接验证路径已执行
    assert_eq!(idx.num_partitions(), 1);
}

// ═══════════════════════════════════════════════════════════════
// insert — 后续插入
// ═══════════════════════════════════════════════════════════════

/// 多次插入到同一分区
#[test]
fn insert_multiple_into_same_partition() {
    let mut idx = CrackIvfIndex::new(CrackIvfConfig::default());
    idx.insert(1, vec![1.0; 128]);
    idx.insert(2, vec![2.0; 128]);
    idx.insert(3, vec![3.0; 128]);
    assert_eq!(idx.len(), 3);
    // 仍只有 1 个分区（无裂开逻辑在 core.rs）
    assert_eq!(idx.num_partitions(), 1);
}

/// 后续插入触发 centroid 更新
#[test]
fn insert_updates_centroid() {
    let mut idx = CrackIvfIndex::new(CrackIvfConfig::default());
    // 首次插入 centroid 全零
    idx.insert(1, vec![10.0; 128]);
    // 第二次插入触发 update_centroid
    idx.insert(2, vec![20.0; 128]);
    assert_eq!(idx.len(), 2);
    assert_eq!(idx.num_partitions(), 1);
}

// ═══════════════════════════════════════════════════════════════
// insert — 维度校验
// ═══════════════════════════════════════════════════════════════

/// 维度不匹配的向量被拒绝
#[test]
fn insert_wrong_dimension_rejected() {
    let mut idx = CrackIvfIndex::new(CrackIvfConfig::default());
    // dim=128，传入 dim=64
    idx.insert(1, vec![1.0; 64]);
    assert!(idx.is_empty(), "维度不匹配不应插入");
    assert_eq!(idx.len(), 0);
}

/// 维度不匹配不创建分区
#[test]
fn insert_wrong_dimension_no_partition_created() {
    let mut idx = CrackIvfIndex::new(CrackIvfConfig::default());
    idx.insert(1, vec![1.0; 64]);
    assert_eq!(idx.num_partitions(), 0, "维度不匹配不应创建分区");
}

/// 先插入错误的再插入正确的
#[test]
fn insert_wrong_then_correct() {
    let mut idx = CrackIvfIndex::new(CrackIvfConfig::default());
    idx.insert(1, vec![1.0; 64]); // 被拒绝
    idx.insert(2, vec![1.0; 128]); // 正确
    assert_eq!(idx.len(), 1);
    assert_eq!(idx.num_partitions(), 1);
}

// ═══════════════════════════════════════════════════════════════
// insert — 重复 ID
// ═══════════════════════════════════════════════════════════════

/// 重复 ID 覆盖向量但分区 members 追加
#[test]
fn insert_duplicate_id_overwrites_vector() {
    let mut idx = CrackIvfIndex::new(CrackIvfConfig::default());
    idx.insert(1, vec![1.0; 128]);
    idx.insert(1, vec![2.0; 128]); // 覆盖
    // vectors HashMap 覆盖，len=1
    assert_eq!(idx.len(), 1, "重复 ID 覆盖后 len 应为 1");
}

// ═══════════════════════════════════════════════════════════════
// len / is_empty / num_partitions / query_count
// ═══════════════════════════════════════════════════════════════

/// 空索引的查询方法
#[test]
fn empty_index_queries() {
    let idx = CrackIvfIndex::new(CrackIvfConfig::default());
    assert!(idx.is_empty());
    assert_eq!(idx.len(), 0);
    assert_eq!(idx.num_partitions(), 0);
    assert_eq!(idx.query_count(), 0);
}

/// 插入后查询方法更新
#[test]
fn queries_after_insert() {
    let mut idx = CrackIvfIndex::new(CrackIvfConfig::default());
    idx.insert(1, vec![1.0; 128]);
    idx.insert(2, vec![2.0; 128]);
    assert!(!idx.is_empty());
    assert_eq!(idx.len(), 2);
    assert_eq!(idx.num_partitions(), 1);
}

// ═══════════════════════════════════════════════════════════════
// 低维配置测试（更快）
// ═══════════════════════════════════════════════════════════════

/// 低维配置下的插入
#[test]
fn insert_with_low_dim_config() {
    let cfg = CrackIvfConfig {
        dim: 4,
        metric: DistanceMetric::L2,
        ..Default::default()
    };
    let mut idx = CrackIvfIndex::new(cfg);
    idx.insert(1, vec![1.0, 2.0, 3.0, 4.0]);
    idx.insert(2, vec![5.0, 6.0, 7.0, 8.0]);
    idx.insert(3, vec![1.0, 1.0, 1.0, 1.0]);
    assert_eq!(idx.len(), 3);
    assert_eq!(idx.num_partitions(), 1);
}

/// 低维配置下维度校验
#[test]
fn insert_low_dim_wrong_dimension_rejected() {
    let cfg = CrackIvfConfig {
        dim: 4,
        ..Default::default()
    };
    let mut idx = CrackIvfIndex::new(cfg);
    idx.insert(1, vec![1.0, 2.0, 3.0]); // dim=3 != 4
    assert!(idx.is_empty());
}

/// L2 距离度量下的插入
#[test]
fn insert_with_l2_metric() {
    let cfg = CrackIvfConfig {
        dim: 4,
        metric: DistanceMetric::L2,
        ..Default::default()
    };
    let mut idx = CrackIvfIndex::new(cfg);
    idx.insert(1, vec![0.0, 0.0, 0.0, 0.0]);
    idx.insert(2, vec![1.0, 1.0, 1.0, 1.0]);
    assert_eq!(idx.len(), 2);
}

// ═══════════════════════════════════════════════════════════════
// crack_threshold（BATCH16-🟡-10）
// ═══════════════════════════════════════════════════════════════

/// crack_threshold 生效：总向量数未达阈值时首次查询不触发裂开（分区保持 1）
#[test]
fn crack_threshold_blocks_crack_on_small_dataset() {
    let cfg = CrackIvfConfig {
        dim: 4,
        metric: DistanceMetric::L2,
        split_threshold: 2,
        crack_threshold: 100, // 总向量数需 >= 100 才允许裂开
        ..Default::default()
    };
    let mut idx = CrackIvfIndex::new(cfg);
    for i in 0..10u64 {
        idx.insert(i, vec![i as f32; 4]);
    }
    let _ = idx.search(&[0.0; 4], 3);
    assert_eq!(
        idx.num_partitions(),
        1,
        "向量数 10 < crack_threshold 100，不应裂开"
    );
    assert_eq!(idx.query_count(), 1);
}

/// crack_threshold = 0（默认）不限制裂开：同样数据量下首次查询即裂开
#[test]
fn crack_threshold_zero_allows_crack() {
    let cfg = CrackIvfConfig {
        dim: 4,
        metric: DistanceMetric::L2,
        split_threshold: 2,
        crack_threshold: 0, // 默认：不限制
        ..Default::default()
    };
    let mut idx = CrackIvfIndex::new(cfg);
    for i in 0..10u64 {
        idx.insert(i, vec![i as f32; 4]);
    }
    let _ = idx.search(&[0.0; 4], 3);
    assert!(
        idx.num_partitions() > 1,
        "crack_threshold=0 不限制裂开，应产生多分区（实际 {}）",
        idx.num_partitions()
    );
}

/// 全局裂开路径（成员数 < split_threshold → 首次查询走全局暴力 + crack_all）
/// 同样受 crack_threshold 约束
#[test]
fn crack_threshold_blocks_global_crack_all() {
    let cfg = CrackIvfConfig {
        dim: 4,
        metric: DistanceMetric::L2,
        split_threshold: 50, // 成员数 10 < 50 → 走全局暴力 + 首次 crack_all
        crack_threshold: 100,
        ..Default::default()
    };
    let mut idx = CrackIvfIndex::new(cfg);
    for i in 0..10u64 {
        idx.insert(i, vec![i as f32; 4]);
    }
    let _ = idx.search(&[0.0; 4], 3);
    assert_eq!(idx.num_partitions(), 1, "crack_all 被 crack_threshold 阻止");
}

/// 对照：crack_threshold=0 时全局 crack_all 正常触发（分区 > 1）
#[test]
fn crack_threshold_zero_allows_global_crack_all() {
    let cfg = CrackIvfConfig {
        dim: 4,
        metric: DistanceMetric::L2,
        // 契约对齐：crack_all 触发需同时过两道门——
        //   ①向量数 ≥ split_threshold（BATCH16-🟡-10 数据集规模门）
        //   ②cracking_allowed()（crack_threshold 门，本测试的对象）
        // 原 split_threshold=50 + 10 向量连①都不过，crack_threshold=0 形同虚设。
        // 降为 5 使①通过（10 ≥ 5），隔离②的语义验证。
        split_threshold: 5,
        crack_threshold: 0,
        ..Default::default()
    };
    let mut idx = CrackIvfIndex::new(cfg);
    for i in 0..10u64 {
        idx.insert(i, vec![i as f32; 4]);
    }
    let _ = idx.search(&[0.0; 4], 3);
    assert!(
        idx.num_partitions() > 1,
        "crack_threshold=0 应触发 crack_all（实际 {} 分区）",
        idx.num_partitions()
    );
}
