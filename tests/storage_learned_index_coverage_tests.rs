//! LIPP 学习索引覆盖率测试 — LippIndex 全方法分支覆盖
//!
//! 测试基于 SIGMOD 2021 论文的 LIPP（Learning Index with Precise Positioning）
//! 索引：PLA 预测 + 零误差精确映射，消除 last-mile 搜索。

use pks_db::storage::learned_index_pla::lipp::LippIndex;

// ─── 构造与初始状态 ───────────────────────────────────────────────────

/// 新构造的 LippIndex 精确命中率为 0
#[test]
fn new_lipp_index_exact_hit_rate_is_zero() {
    let idx = LippIndex::new(8);
    assert_eq!(idx.exact_hit_rate(), 0.0);
}

/// 未训练未查找时 exact_hit_rate 为 0
#[test]
fn untrained_untouched_exact_hit_rate_is_zero() {
    let idx = LippIndex::new(16);
    assert_eq!(idx.exact_hit_rate(), 0.0);
}

/// max_error = 0 合法（零误差 PLA）
#[test]
fn new_with_zero_max_error() {
    let idx = LippIndex::new(0);
    assert_eq!(idx.exact_hit_rate(), 0.0);
}

/// max_error 大值合法
#[test]
fn new_with_large_max_error() {
    let idx = LippIndex::new(10_000);
    assert_eq!(idx.exact_hit_rate(), 0.0);
}

// ─── 训练 + 精确查找 ──────────────────────────────────────────────────

/// 线性数据 (keys = positions) 训练后全部精确命中
#[test]
fn linear_keys_all_exact_hits() {
    let mut idx = LippIndex::new(8);
    let keys: Vec<f64> = (0..10u64).map(|i| i as f64 * 10.0).collect();
    let positions: Vec<u64> = (0..10u64).collect();

    idx.train(&keys, &positions);

    for i in 0..10 {
        let (pos, need_search) = idx.lookup(keys[i]);
        assert!(!need_search, "key={} 应精确命中", keys[i]);
        assert_eq!(pos, positions[i]);
    }
}

/// 训练后精确命中率为 100%
#[test]
fn exact_hit_rate_100_percent_for_linear_data() {
    let mut idx = LippIndex::new(8);
    let keys: Vec<f64> = (0..20).map(|i| i as f64 * 5.0).collect();
    let positions: Vec<u64> = (0..20).collect();

    idx.train(&keys, &positions);
    for k in &keys {
        idx.lookup(*k);
    }
    assert!((idx.exact_hit_rate() - 1.0).abs() < 1e-9);
}

/// 零误差 PLA 训练后全部精确命中
#[test]
fn zero_error_pla_gives_full_exact_hits() {
    let mut idx = LippIndex::new(0);
    // 完全线性的数据
    let keys: Vec<f64> = vec![0.0, 10.0, 20.0, 30.0, 40.0];
    let positions: Vec<u64> = vec![0, 10, 20, 30, 40];

    idx.train(&keys, &positions);
    for k in keys.iter().take(4) {
        let (pos, need) = idx.lookup(*k);
        assert!(!need, "零误差 PLA 应在 key={} 精确命中", k);
        assert_eq!(pos as f64, *k);
    }
}

// ─── 非精确查找（预测 + last-mile） ───────────────────────────────────

/// 非精确训练后未训练键需要 last-mile 搜索
#[test]
fn unknown_key_requires_last_mile_search() {
    let mut idx = LippIndex::new(8);
    let keys: Vec<f64> = vec![0.0, 10.0, 20.0];
    let positions: Vec<u64> = vec![0, 10, 20];

    idx.train(&keys, &positions);
    let (pos, need) = idx.lookup(5.0);
    assert!(need, "未训练的 key 应需要 last-mile 搜索");
    // PLA 预测应给出近似位置
    assert!(pos <= 10, "预测位置应在区间内");
}

/// 随机数据部分精确命中
#[test]
fn random_data_partial_exact_hits() {
    let mut idx = LippIndex::new(16);
    let keys: Vec<f64> = vec![0.3, 1.7, 4.5, 9.1];
    let positions: Vec<u64> = vec![0, 1, 4, 9];

    idx.train(&keys, &positions);
    // 查找训练的 key（应精确命中）
    let (_, need) = idx.lookup(4.5);
    assert!(!need);

    // 查找未训练的 key（last-mile）
    let (_, need) = idx.lookup(5.0);
    assert!(need);
}

/// 查找训练过的 key 后再次查找 still 精确命中
#[test]
fn repeated_lookup_on_trained_key_still_exact() {
    let mut idx = LippIndex::new(8);
    idx.train(&[0.0, 1.0], &[0, 1]);
    idx.lookup(0.0);
    idx.lookup(1.0);
    // 再次查找
    let (pos, need) = idx.lookup(0.0);
    assert!(!need);
    assert_eq!(pos, 0);
}

// ─── 边界条件 ─────────────────────────────────────────────────────────

/// 空数据集训练不 panic
#[test]
fn train_on_empty_data() {
    let mut idx = LippIndex::new(8);
    idx.train(&[], &[]);
    // 查找应需要 last-mile
    let (_, need) = idx.lookup(42.0);
    assert!(need);
    assert_eq!(idx.exact_hit_rate(), 0.0);
}

/// 单元素训练后精确命中
#[test]
fn single_element_training() {
    let mut idx = LippIndex::new(8);
    idx.train(&[3.14], &[42]);
    let (pos, need) = idx.lookup(3.14);
    assert!(!need);
    assert_eq!(pos, 42);
}

/// 负值 key
#[test]
fn negative_key_values() {
    let mut idx = LippIndex::new(8);
    let keys: Vec<f64> = vec![-10.0, -5.0, 0.0, 5.0, 10.0];
    let positions: Vec<u64> = vec![0, 5, 10, 15, 20];

    idx.train(&keys, &positions);
    let (pos, need) = idx.lookup(-5.0);
    assert!(!need);
    assert_eq!(pos, 5);
}

/// 大值 key
#[test]
fn large_key_values() {
    let mut idx = LippIndex::new(64);
    let keys: Vec<f64> = vec![1e9, 2e9, 3e9];
    let positions: Vec<u64> = vec![100, 200, 300];

    idx.train(&keys, &positions);
    let (pos, need) = idx.lookup(2e9);
    assert!(!need);
    assert_eq!(pos, 200);
}

/// max_error=0 时非精确训练的部分 key 仍需要 last-mile
#[test]
fn zero_error_with_nonlinear_data_requires_last_mile() {
    let mut idx = LippIndex::new(0);
    // 非线性数据
    let keys: Vec<f64> = vec![0.0, 1.0, 4.0, 9.0, 16.0];
    let positions: Vec<u64> = vec![0, 1, 4, 9, 16];

    idx.train(&keys, &positions);
    // 查中间值
    let (_, need) = idx.lookup(6.5);
    assert!(need);
}

// ─── 扩展训练 ─────────────────────────────────────────────────────────

/// 两次训练（第二次增加数据）
#[test]
fn retrain_adds_new_data() {
    let mut idx = LippIndex::new(8);
    idx.train(&[0.0, 1.0, 2.0], &[0, 1, 2]);
    // 第二次训练 — 扩展更多数据
    idx.train(&[0.0, 10.0, 20.0, 30.0], &[0, 10, 20, 30]);

    // 新训练的 key 精确命中
    let (pos, need) = idx.lookup(10.0);
    assert!(!need, "第二次训练的新 key 应可查");
    assert_eq!(pos, 10);

    // 旧训练的 key 仍然命中（exact_map 累积）
    let (pos, need) = idx.lookup(2.0);
    assert!(!need, "第一次训练的旧 key 仍在 exact_map");
    assert_eq!(pos, 2);
}

/// 训练后空查（不 panic）
#[test]
fn lookup_without_training() {
    let mut idx = LippIndex::new(8);
    let (_pos, need) = idx.lookup(42.0);
    assert!(need);
    // PLA 未训练应返回 max_error+1=9
}

// ─── 幂等性 ───────────────────────────────────────────────────────────

/// 相同训练数据的两个索引行为一致
#[test]
fn identical_training_yields_same_behavior() {
    let data: Vec<f64> = (0..10).map(|i| i as f64).collect();
    let pos: Vec<u64> = (0..10).collect();

    let mut a = LippIndex::new(4);
    let mut b = LippIndex::new(4);
    a.train(&data, &pos);
    b.train(&data, &pos);

    for k in &data {
        let (pa, na) = a.lookup(*k);
        let (pb, nb) = b.lookup(*k);
        assert_eq!(pa, pb);
        assert_eq!(na, nb);
    }
    assert_eq!(a.exact_hit_rate(), b.exact_hit_rate());
}

/// 训练+全部查找后的 exact_hit_rate 可重复
#[test]
fn exact_hit_rate_reproducible() {
    let data: Vec<f64> = vec![0.0, 1.0, 2.0, 3.0];
    let pos: Vec<u64> = vec![0, 1, 2, 3];

    let mut idx = LippIndex::new(4);
    idx.train(&data, &pos);
    for k in &data {
        idx.lookup(*k);
    }
    let r1 = idx.exact_hit_rate();
    for k in &data {
        idx.lookup(*k);
    }
    let r2 = idx.exact_hit_rate();
    assert_eq!(r1, r2);
}
