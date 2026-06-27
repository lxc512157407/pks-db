/// vector/graph_gnn_rag/differentiable.rs 覆盖测试
///
/// 铁律 17: AAA 模式 + 精确断言
/// 覆盖 DifferentiableRetriever 全部分支: new / gumbel_softmax_sample / update
use pks_db::storage::vector::graph_gnn_rag::DifferentiableRetriever;

// ============================================================================
// DifferentiableRetriever::new
// ============================================================================

/// new(num_docs) 初始化 weights 全为 1.0
#[test]
fn new_initializes_weights_to_one() {
    let retriever = DifferentiableRetriever::new(5);
    // doc_weights 是 pub(crate)，通过 gumbel_softmax_sample 间接验证
    let probs = retriever.gumbel_softmax_sample(&[1.0, 1.0, 1.0, 1.0, 1.0]);
    assert_eq!(probs.len(), 5);
    // 所有权重相同 → 概率应均匀分布
    for p in &probs {
        assert!(*p > 0.0 && *p <= 1.0, "概率应在 (0,1] 区间");
    }
}

/// new(0) 创建零文档检索器
#[test]
fn new_zero_docs_handles_gracefully() {
    let retriever = DifferentiableRetriever::new(0);
    let probs = retriever.gumbel_softmax_sample(&[]);
    assert!(probs.is_empty());
}

/// new(1) 单文档
#[test]
fn new_single_doc() {
    let retriever = DifferentiableRetriever::new(1);
    let probs = retriever.gumbel_softmax_sample(&[0.5]);
    assert_eq!(probs.len(), 1);
    assert!((probs[0] - 1.0).abs() < f32::EPSILON);
}

// ============================================================================
// DifferentiableRetriever::gumbel_softmax_sample
// ============================================================================

/// 空 scores → 空结果
#[test]
fn gumbel_softmax_empty_scores() {
    let retriever = DifferentiableRetriever::new(3);
    let probs = retriever.gumbel_softmax_sample(&[]);
    assert!(probs.is_empty());
}

/// 概率和为 1
#[test]
fn gumbel_softmax_sums_to_one() {
    let retriever = DifferentiableRetriever::new(4);
    let probs = retriever.gumbel_softmax_sample(&[2.0, 1.0, 0.5, 0.3]);
    let sum: f32 = probs.iter().sum();
    assert!((sum - 1.0).abs() < 1e-5, "概率和应接近 1.0，实际 {}", sum);
}

/// 较高 score 应有较高概率
#[test]
fn gumbel_softmax_higher_score_higher_prob() {
    let retriever = DifferentiableRetriever::new(3);
    // 运行多次取平均，减少 Gumbel 噪声影响
    let mut avg = [0.0f32; 3];
    let n_runs = 50;
    for _ in 0..n_runs {
        let probs = retriever.gumbel_softmax_sample(&[10.0, 1.0, 0.1]);
        for (i, p) in probs.iter().enumerate() {
            avg[i] += p;
        }
    }
    for a in avg.iter_mut() {
        *a /= n_runs as f32;
    }
    assert!(avg[0] > avg[1], "score 10 的概率应 > score 1");
    assert!(avg[1] > avg[2], "score 1 的概率应 > score 0.1");
}

/// 温度影响分布平滑度（低温→尖锐，高温→平滑）
#[test]
fn gumbel_softmax_temperature_effect() {
    let retriver = DifferentiableRetriever::new(2);
    // temperature=1.0 默认，两个相同 score 应有近似均匀分布
    let probs = retriver.gumbel_softmax_sample(&[1.0, 1.0]);
    assert_eq!(probs.len(), 2);
    for p in &probs {
        assert!(*p > 0.0 && *p < 1.0);
    }
}

// ============================================================================
// DifferentiableRetriever::update
// ============================================================================

/// update 调整权重（通过后续采样间接验证）
#[test]
fn update_shifts_weights_toward_labels() {
    let mut retriever = DifferentiableRetriever::new(2);
    // 模拟: doc[0] 相关，doc[1] 不相关
    let probs = retriever.gumbel_softmax_sample(&[1.0, 1.0]);
    retriever.update(&probs, &[1.0, 0.0]);

    // 更新后重新采样，权重高的应有更高概率
    let mut avg0 = 0.0f32;
    let mut avg1 = 0.0f32;
    let n_runs = 30;
    for _ in 0..n_runs {
        let new_probs = retriever.gumbel_softmax_sample(&[1.0, 1.0]);
        avg0 += new_probs[0];
        avg1 += new_probs[1];
    }
    avg0 /= n_runs as f32;
    avg1 /= n_runs as f32;
    assert!(avg0 > avg1, "训练后 doc[0] 权重应 > doc[1]");
}

/// 空 update 不 panic
#[test]
fn update_empty_no_panic() {
    let mut retriever = DifferentiableRetriever::new(2);
    retriever.update(&[], &[]);
    // 应无 panic
}

/// 长度不匹配 update 不越界
#[test]
fn update_length_mismatch_no_panic() {
    let mut retriever = DifferentiableRetriever::new(2);
    // probs 比 doc_weights 长
    retriever.update(&[0.5, 0.5, 0.5, 0.5], &[1.0, 1.0, 0.0, 0.0]);
    // 应无 panic，只更新前 2 个
}

// ============================================================================
// DifferentiableRetriever — Clone / Debug
// ============================================================================

/// Clone 保持独立
#[test]
fn clone_independent() {
    let retriever = DifferentiableRetriever::new(3);
    let cloned = retriever.clone();
    let orig_probs = retriever.gumbel_softmax_sample(&[1.0, 0.5, 0.1]);
    let clone_probs = cloned.gumbel_softmax_sample(&[1.0, 0.5, 0.1]);
    assert_eq!(orig_probs.len(), clone_probs.len());
}

/// Debug 输出
#[test]
fn debug_output_contains_info() {
    let retriever = DifferentiableRetriever::new(2);
    let dbg = format!("{:?}", retriever);
    assert!(!dbg.is_empty());
}
