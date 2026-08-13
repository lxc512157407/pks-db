//! learned_index_pla::tiny_model 覆盖率驱动集成测试
//!
//! 覆盖目标：`TinyInferenceModel`（纯矩阵推理 + softmax + 单步 SGD）。
//! 注意：权重经线程本地 PRNG（种子 12345）Xavier 初始化，跨线程/多次 new 结果不同，
//! 故只测**结构不变量**（softmax 和为 1、维度、argmax 范围），不断言具体权重值。
//! 维度：predict（softmax 稳定/空输出/空输入/输入截断）/ train_one / predict_class（含 NaN 分支）。
//! 对标铁律 16/17。

use crate::storage::learned_index_pla::TinyInferenceModel;

use proptest::prelude::*;

// ── predict softmax 不变量 ─────────────────────────────────────

/// predict 返回 output_dim 个概率，和为 1，均 ∈ [0,1]。
#[test]
fn tiny_predict_returns_valid_softmax() {
    let model = TinyInferenceModel::new(3, 4);

    let probs = model.predict(&[1.0, 2.0, 3.0]);

    assert_eq!(probs.len(), 4);
    let sum: f32 = probs.iter().sum();
    assert!((sum - 1.0).abs() < 1e-5, "softmax 应和为 1，实际 {}", sum);
    for &p in &probs {
        assert!((0.0..=1.0).contains(&p), "概率 {} 越界", p);
    }
}

/// output_dim 为 0：predict 返回空 vec。
#[test]
fn tiny_predict_zero_output_dim_returns_empty() {
    let model = TinyInferenceModel::new(2, 0);

    let probs = model.predict(&[1.0, 2.0]);

    assert!(probs.is_empty());
}

/// input_dim 为 0：predict 仍返回 output_dim 个等概率（仅 bias，softmax 后均匀）。
#[test]
fn tiny_predict_zero_input_dim_uniform() {
    let model = TinyInferenceModel::new(0, 3);

    let probs = model.predict(&[]);

    assert_eq!(probs.len(), 3);
    // bias 全 0 → scores 全 0 → softmax 均匀 1/3
    for &p in &probs {
        assert!(
            (p - (1.0 / 3.0)).abs() < 1e-5,
            "零输入维度应均匀分布，实际 {}",
            p
        );
    }
}

/// 输入长于 input_dim：take(input_dim) 截断，仍返回合法 softmax。
#[test]
fn tiny_predict_input_longer_than_input_dim_truncated() {
    let model = TinyInferenceModel::new(2, 2);

    let probs = model.predict(&[1.0, 2.0, 99.0, 99.0]); // 多余两个应被截断

    assert_eq!(probs.len(), 2);
    let sum: f32 = probs.iter().sum();
    assert!((sum - 1.0).abs() < 1e-5);
}

// ── predict_class（argmax）─────────────────────────────────────

/// predict_class 返回 [0, output_dim) 内的索引。
#[test]
fn tiny_predict_class_in_range() {
    let model = TinyInferenceModel::new(3, 5);

    let class = model.predict_class(&[0.5, -1.0, 2.0]);

    assert!(class < 5);
}

/// output_dim 为 0：predict_class 回退 0（unwrap_or 分支）。
#[test]
fn tiny_predict_class_empty_returns_zero() {
    let model = TinyInferenceModel::new(2, 0);

    assert_eq!(model.predict_class(&[1.0, 2.0]), 0);
}

/// NaN 输入使 scores 含 NaN：partial_cmp 返回 None → unwrap_or(Equal)，不 panic、返回合法索引。
#[test]
fn tiny_predict_class_nan_input_does_not_panic() {
    let model = TinyInferenceModel::new(2, 3);

    let class = model.predict_class(&[f32::NAN, 1.0]);

    assert!(class < 3, "NaN 输入下 predict_class 仍应返回合法索引");
}

// ── train_one（单步 SGD）───────────────────────────────────────

/// train_one 后模型维度不变、predict 仍是合法 softmax。
#[test]
fn tiny_train_one_preserves_softmax_property() {
    let mut model = TinyInferenceModel::new(3, 3);

    model.train_one(&[1.0, 0.0, -1.0], 1, 0.1);

    let probs = model.predict(&[1.0, 0.0, -1.0]);
    assert_eq!(probs.len(), 3);
    let sum: f32 = probs.iter().sum();
    assert!((sum - 1.0).abs() < 1e-5, "训练后 softmax 仍应和为 1");
}

// ── proptest 不变量 ────────────────────────────────────────────

proptest! {
    /// 不变量：任意有限输入下 predict 返回 output_dim 个概率，和为 1，均 ∈ [0,1]。
    #[test]
    fn prop_predict_valid_softmax(
        input_dim in 1usize..6,
        output_dim in 1usize..6,
        input in proptest::collection::vec(-1e3f32..1e3, 6)
    ) {
        let model = TinyInferenceModel::new(input_dim, output_dim);
        let input = &input[..input_dim];

        let probs = model.predict(input);

        prop_assert_eq!(probs.len(), output_dim);
        let sum: f32 = probs.iter().sum();
        prop_assert!((sum - 1.0).abs() < 1e-3, "sum={}", sum);
        for &p in &probs {
            prop_assert!(p.is_finite() && (0.0..=1.0).contains(&p), "p={}", p);
        }
    }

    /// 不变量：predict_class 恒返回 [0, output_dim) 内索引。
    #[test]
    fn prop_predict_class_in_range(
        input_dim in 1usize..6,
        output_dim in 1usize..6,
        input in proptest::collection::vec(-1e3f32..1e3, 6)
    ) {
        let model = TinyInferenceModel::new(input_dim, output_dim);
        let input = &input[..input_dim];

        let class = model.predict_class(input);

        prop_assert!(class < output_dim);
    }

    /// 不变量：train_one 后 predict 仍是和为 1 的 softmax。
    #[test]
    fn prop_train_one_keeps_softmax(
        input_dim in 1usize..5,
        output_dim in 2usize..5,
        input in proptest::collection::vec(-1e2f32..1e2, 5),
        target in 0usize..5,
        lr in 0.0f32..1.0,
    ) {
        let mut model = TinyInferenceModel::new(input_dim, output_dim);
        let input = &input[..input_dim];
        let target = target % output_dim;
        model.train_one(input, target, lr);

        let probs = model.predict(input);
        let sum: f32 = probs.iter().sum();
        prop_assert!((sum - 1.0).abs() < 1e-3, "训练后 sum={}", sum);
    }
}
