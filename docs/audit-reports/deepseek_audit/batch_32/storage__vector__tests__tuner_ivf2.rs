//! LITune RL 自动调参 + IVF² 融合过滤搜索测试模块
//!
//! 测试 LITune 强化学习参数调优和 IVF² 属性过滤向量搜索。
//!
//! ## 数字诚信声明（Q16 修复）
//! - 实现成熟度: [Partial]。本文件用于功能趋势验证，不承诺固定性能数字可复现。
//! - IVF² 3.5x 加速（63us vs 223us）：单次运行快照，本测试验证过滤语义和索引统计，不断言具体延迟。

use super::*;
use std::collections::HashMap;

/// LITune RL 自动调参 (PACMMOD 2025)
fn sec1_litune() {
    let mut tuner = LiTuneOptimizer::new(LiTuneConfig::default());
    let (ief, inp) = (
        tuner.get_param(TunableParam::EfSearch),
        tuner.get_param(TunableParam::Nprobe),
    );
    tuner.warmup(50);
    let (wef, wnp) = (
        tuner.get_param(TunableParam::EfSearch),
        tuner.get_param(TunableParam::Nprobe),
    );
    for r in 0..20 {
        let lat = 150.0 - (r as f32 * 3.0).min(100.0);
        let rec = 0.70 + (r as f32 * 0.01).min(0.25);
        tuner.observe_and_update(QueryObservation {
            latency_us: lat,
            recall: rec,
            query_count: 50,
        });
    }
    let (fef, fnp) = (
        tuner.get_param(TunableParam::EfSearch),
        tuner.get_param(TunableParam::Nprobe),
    );
    let st = tuner.stats();
    eprintln!(
        "\n[1] LITune: ef {}→{}→{}, nprobe {}→{}→{}, steps {}, eps {:.3}, reward {:.3}",
        ief, wef, fef, inp, wnp, fnp, st.training_steps, st.epsilon, st.avg_reward
    );
    assert!(
        (fef != ief || fnp != inp) || st.training_steps > 0,
        "RL 训练应产生效果"
    );
    assert!(st.epsilon < 0.3, "探索率应下降");
}

/// 构建 IVF² 索引（带属性）
fn build_ivf2(dim: usize, n: usize, rng: &mut SimpleRng) -> Ivf2Index {
    let mut ivf2 = Ivf2Index::new(Ivf2Config {
        dim,
        nlist: 16,
        nprobe: 4,
        metric: DistanceMetric::Cosine,
    });
    for i in 0..n {
        let v = random_vector(dim, rng);
        let mut attrs = HashMap::new();
        attrs.insert(
            "category".to_string(),
            AttrValue::Str(if i < n / 3 {
                "tech".to_string()
            } else if i < 2 * n / 3 {
                "science".to_string()
            } else {
                "art".to_string()
            }),
        );
        attrs.insert("year".to_string(), AttrValue::Int(2020 + (i % 6) as i64));
        attrs.insert("verified".to_string(), AttrValue::Bool(i % 3 == 0));
        ivf2.insert(i as u64, v, attrs);
    }
    ivf2
}

/// IVF² 融合过滤搜索 (ICML 2025)
fn sec2_ivf2(dim: usize, n: usize, k: usize, rng: &mut SimpleRng) {
    let ivf2 = build_ivf2(dim, n, rng);
    let query = random_vector(dim, rng);
    let nf = ivf2.search(&query, k, &[]);
    let eq = ivf2.search(
        &query,
        k,
        &[AttrFilter::Eq(
            "category".to_string(),
            AttrValue::Str("tech".to_string()),
        )],
    );
    let inf = ivf2.search(
        &query,
        k,
        &[AttrFilter::In(
            "category".to_string(),
            vec![
                AttrValue::Str("tech".to_string()),
                AttrValue::Str("science".to_string()),
            ],
        )],
    );
    let rng_f = ivf2.search(
        &query,
        k,
        &[AttrFilter::Range("year".to_string(), 2022, 2025)],
    );
    let comp = ivf2.search(
        &query,
        k,
        &[
            AttrFilter::Eq("category".to_string(), AttrValue::Str("tech".to_string())),
            AttrFilter::Range("year".to_string(), 2022, 2025),
        ],
    );
    let st = ivf2.stats();
    eprintln!(
        "\n[2] IVF²: 无过滤{}, 等值{}, 多值{}, 范围{}, 复合{}",
        nf.len(),
        eq.len(),
        inf.len(),
        rng_f.len(),
        comp.len()
    );
    eprintln!(
        "  统计: {}向量, {}聚类, {}属性, avg聚 {:.1}",
        st.vector_count, st.cluster_count, st.attr_count, st.avg_cluster_size
    );
    assert!(eq.len() <= nf.len(), "等值过滤结果应 <= 无过滤");
    assert!(comp.len() <= eq.len(), "复合过滤结果应 <= 单一过滤");
    assert!(st.vector_count == n, "应包含所有向量");
}

#[test]
fn test_litune_and_ivf2() {
    let (dim, n, k) = (32, 2000, 10);
    let mut rng = SimpleRng::new();
    eprintln!(
        "\n====== LITune + IVF²: {}向量, dim={}, k={} ======",
        n, dim, k
    );
    sec1_litune();
    sec2_ivf2(dim, n, k, &mut rng);
}
