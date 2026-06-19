//! GPTuner + TranSQL+ + SVFusion 集成测试模块
//!
//! 测试 GPTuner 轻量模型驱动调参、TranSQL+ 数据库内推理、SVFusion CPU-GPU 协同搜索。
//!
//! ## 数字诚信声明（Q15 修复）
//! - SVFusion 2.2x 加速：CPU 模拟值（无真实 GPU 硬件调用），GPU 利用率 100% 为标志位计算

use super::*;
use std::collections::HashMap;
use std::time::Instant;

/// DatasetProfile 构造快捷方式
#[allow(clippy::too_many_arguments)]
fn dp(
    vc: usize,
    dim: usize,
    lat: f32,
    rec: f32,
    sel: f32,
    grow: usize,
    ssd: bool,
    mem: usize,
) -> DatasetProfile {
    DatasetProfile {
        vector_count: vc,
        dimensions: dim,
        avg_query_latency_us: lat,
        target_recall: rec,
        filter_selectivity: sel,
        growth_rate: grow,
        has_ssd: ssd,
        memory_mb: mem,
    }
}

fn report_rec(label: &str, r: &TuningRecommendation) {
    eprintln!(
        "  {}: ef={}, M={}, nprobe={}, conf {:.1}%",
        label,
        r.params.get(&TunableParam::EfSearch).unwrap_or(&0),
        r.params.get(&TunableParam::M).unwrap_or(&0),
        r.params.get(&TunableParam::Nprobe).unwrap_or(&0),
        r.confidence * 100.0
    );
}

/// GPTuner 轻量模型驱动调参 (SIGMOD Record 2025)
fn sec1_gptuner() {
    let mut tuner = GPTuner::new(GPTunerConfig::default());
    let sr = tuner.recommend(&dp(5000, 32, 50.0, 0.90, 0.5, 100, false, 256));
    report_rec("小(5K,dim32)", &sr);
    let mr = tuner.recommend(&dp(500_000, 128, 200.0, 0.95, 0.3, 1000, true, 2048));
    report_rec("中(500K,dim128)", &mr);
    let lr = tuner.recommend(&dp(5_000_000, 768, 500.0, 0.99, 0.05, 10000, true, 512));
    report_rec("大(5M,dim768,低内存)", &lr);
    let fb = tuner.feedback(QueryObservation {
        latency_us: 300.0,
        recall: 0.85,
        query_count: 100,
    });
    eprintln!(
        "  RL反馈: {}",
        fb.map(|r| r.rationale)
            .unwrap_or_else(|| "无需调整".to_string())
    );
    let sef = *sr.params.get(&TunableParam::EfSearch).unwrap_or(&0);
    let lef = *lr.params.get(&TunableParam::EfSearch).unwrap_or(&0);
    assert!(lef > sef, "大数据集应推荐更大的 ef");
}

fn make_qf(qn: f32, fc: usize, tk: usize, ds: usize, dim: usize) -> QueryFeatures {
    QueryFeatures {
        query_norm: qn,
        filter_count: fc,
        top_k: tk,
        dataset_size: ds,
        dimensions: dim,
    }
}

/// TranSQL+ 重排序 + 相似度 + 投票
fn transql_extras(engine: &mut TransqlEngine, dim: usize) {
    let raw: Vec<(u64, f32)> = vec![(0, 0.3), (1, 0.1), (2, 0.5), (3, 0.2), (4, 0.4)];
    let mut fm = HashMap::new();
    fm.insert(
        0,
        RerankFeatures {
            distance: 0.3,
            position: 100,
            attr_match: 0.9,
        },
    );
    fm.insert(
        1,
        RerankFeatures {
            distance: 0.1,
            position: 500,
            attr_match: 0.2,
        },
    );
    fm.insert(
        2,
        RerankFeatures {
            distance: 0.5,
            position: 10,
            attr_match: 1.0,
        },
    );
    let rr = engine.rerank(&raw, &fm);
    let q = vec![1.0f32; dim];
    let sim = vec![0.95f32; dim];
    let dis: Vec<f32> = (0..dim).map(|i| (i as f32 * 0.1).sin()).collect();
    eprintln!(
        "  重排: {:?}, 相似: sim={}, dis={}",
        rr.iter().map(|(id, _)| *id).collect::<Vec<_>>(),
        engine.judge_similarity(&q, &sim),
        engine.judge_similarity(&q, &dis)
    );
    let e1 = vec![(0u64, 0.1f32), (1, 0.2), (2, 0.3)];
    let e2 = vec![(0u64, 0.15f32), (2, 0.25), (3, 0.1)];
    let e3 = vec![(0u64, 0.12f32), (1, 0.18), (4, 0.5)];
    let voted = engine.ensemble_vote(&[e1, e2, e3]);
    eprintln!(
        "  投票: {:?}",
        voted
            .iter()
            .take(3)
            .map(|(id, d, v)| (*id, *d, *v))
            .collect::<Vec<_>>()
    );
    assert!(rr[0].1 > rr.last().unwrap().1, "重排序后第一个得分应最高");
}

/// TranSQL+ 数据库内推理引擎 (SIGMOD 2025)
fn sec2_transql(n: usize, dim: usize) {
    let mut engine = TransqlEngine::new(TransqlConfig::default());
    let queries = [
        (make_qf(1.0, 0, 1, n, dim), "精确匹配"),
        (make_qf(1.0, 0, 5, n, dim), "模糊搜索"),
        (make_qf(1.0, 3, 50, n, dim), "探索性搜索"),
    ];
    for (f, name) in &queries {
        let intent = engine.classify_query(f);
        let p = engine.intent_to_params(intent);
        let nm = match intent {
            QueryIntent::Exact => "精确",
            QueryIntent::Fuzzy => "模糊",
            QueryIntent::Exploratory => "探索",
        };
        eprintln!(
            "  {}: {}→ef{:.1}x, nprobe{:.1}x, 重排{}",
            nm,
            name,
            p.ef_multiplier,
            p.nprobe_multiplier,
            if p.rerank_enabled { "开" } else { "关" }
        );
    }
    transql_extras(&mut engine, dim);
    let st = engine.stats();
    eprintln!("  推理总次数: {}", st.inference_count);
    assert!(st.inference_count > 0, "应有推理记录");
}

fn svf_cfg(
    dim: usize,
    gpu: bool,
    ssd: bool,
    batch: usize,
    threads: usize,
    depth: usize,
) -> SVFusionConfig {
    SVFusionConfig {
        dim,
        metric: DistanceMetric::Cosine,
        gpu_available: gpu,
        ssd_available: ssd,
        gpu_batch_size: batch,
        cpu_threads: threads,
        pipeline_depth: depth,
    }
}

/// SVFusion CPU-GPU-Disk 协同搜索 (VLDB 2026)
fn sec3_svfusion(dim: usize, n: usize, k: usize, rng: &mut SimpleRng) {
    let mut cpu = SVFusionEngine::new(svf_cfg(dim, false, false, 1024, 2, 2));
    for i in 0..n {
        cpu.insert(i as u64, random_vector(dim, rng));
    }
    let query = random_vector(dim, rng);
    let s1 = Instant::now();
    let cpu_r = cpu.search(&query, k, 500);
    let cpu_us = s1.elapsed().as_micros();

    let mut gpu = SVFusionEngine::new(svf_cfg(dim, true, true, 256, 4, 3));
    for i in 0..n {
        gpu.insert(i as u64, random_vector(dim, rng));
    }
    let s2 = Instant::now();
    let gpu_r = gpu.search(&query, k, 500);
    let gpu_us = s2.elapsed().as_micros();

    let queries: Vec<Vec<f32>> = (0..10).map(|_| random_vector(dim, rng)).collect();
    let s3 = Instant::now();
    let batch_r = gpu.batch_search(&queries, k, 500);
    let batch_us = s3.elapsed().as_micros();

    let cs = cpu.stats();
    let gs = gpu.stats();
    eprintln!(
        "\n[3] SVFusion: CPU {}us({}dist), GPU {}us(G{}+C{}dist), batch {}us({}avg)",
        cpu_us,
        cs.cpu_distance_count,
        gpu_us,
        gs.gpu_distance_count,
        gs.cpu_distance_count,
        batch_us,
        batch_us / queries.len() as u128
    );
    eprintln!("  GPU利用率: {:.1}%", gs.pipeline_utilization * 100.0);
    assert!(cpu_r.len() <= k);
    assert!(gpu_r.len() <= k);
    assert_eq!(batch_r.len(), 10);
}

#[test]
fn test_gptuner_transql_svfusion() {
    let (dim, n, k) = (32, 2000, 10);
    let mut rng = SimpleRng::new();
    eprintln!(
        "\n====== GPTuner + TranSQL+ + SVFusion: {}向量, dim={}, k={} ======",
        n, dim, k
    );
    sec1_gptuner();
    sec2_transql(n, dim);
    sec3_svfusion(dim, n, k, &mut rng);
}
