use super::*;
use crate::storage::vector::svfusion::types::SVFusionConfig;

fn config(dim: usize) -> SVFusionConfig {
    SVFusionConfig {
        dim,
        gpu_available: false,
        ssd_available: false,
        ..SVFusionConfig::default()
    }
}

#[test]
fn new_engine_empty_state() {
    let e = SVFusionEngine::new(config(8));
    let s = e.stats();
    assert_eq!(s.total_queries, 0, "初始统计全零");
    assert_eq!(e.config().dim, 8);
    assert!(e.store_info().is_none(), "未 init_store 无磁盘面");
}

#[test]
fn insert_accumulates_in_memory() {
    let mut e = SVFusionEngine::new(config(4));
    for i in 0..10u64 {
        e.insert(VectorId::from(i), vec![i as f32; 4]);
    }
    // stats 或 vectors 侧应有 10 条（经 search 可见性验证）
    let hits = e.search(&vec![1.0; 4], 5, 10);
    assert!(!hits.is_empty(), "插入后可检索");
}

#[test]
fn search_ranking_brute_force_exact() {
    // 内存路径是暴力扫：最近邻必然排第一
    let mut e = SVFusionEngine::new(config(4));
    e.insert(1u64, vec![1.0, 0.0, 0.0, 0.0]);
    e.insert(2u64, vec![0.0, 1.0, 0.0, 0.0]);
    e.insert(3u64, vec![0.9, 0.1, 0.0, 0.0]);
    let hits = e.search(&[1.0, 0.0, 0.0, 0.0], 2, 10);
    assert_eq!(hits.len(), 2);
    assert_eq!(hits[0].0, 1u64, "精确最近邻第一");
    assert_eq!(hits[1].0, 3u64, "次近邻第二");
}

#[test]
fn search_nan_query_does_not_poison() {
    // 🟠-6 对齐：NaN 查询归零处理，不产 NaN 结果
    let mut e = SVFusionEngine::new(config(4));
    e.insert(1u64, vec![1.0, 0.0, 0.0, 0.0]);
    let bad_query = [f32::NAN, 0.0, 0.0, 0.0];
    let hits = e.search(&bad_query, 5, 10);
    assert!(hits.iter().all(|(_, d)| d.is_finite()), "结果不得含 NaN：{hits:?}");
}

#[test]
fn select_device_thresholds() {
    // gpu=false 时大候选集走 Disk（ssd=false 时回落 Cpu）
    let mut e = SVFusionEngine::new(config(4));
    let small = e.select_device(1);
    let big = e.select_device(10_000);
    let _ = (small, big);
    // 无 GPU/SSD 配置下恒 Cpu
    assert!(matches!(e.select_device(5), crate::storage::vector::svfusion::types::Device::Cpu));
}

#[test]
fn preprocess_zero_norm_guard() {
    let e = SVFusionEngine::new(config(4));
    // 全零查询：norm < 1e-10 → 返回零向量（防除零）
    assert_eq!(e.preprocess(&[0.0; 4]), vec![0.0; 4]);
    // NaN 查询 → 零向量（🟠-6）
    assert_eq!(e.preprocess(&[f32::NAN; 4]), vec![0.0; 4]);
    // 正常查询 → 归一化
    let out = e.preprocess(&[3.0, 4.0, 0.0, 0.0]);
    assert!((out[0] - 0.6).abs() < 1e-6 && (out[1] - 0.8).abs() < 1e-6);
}

#[test]
fn select_device_gpu_and_disk_branches() {
    // GPU 分支：gpu_available 且候选 > gpu_batch_size/4
    let mut gpu_cfg = config(4);
    gpu_cfg.gpu_available = true;
    gpu_cfg.ssd_available = false;
    let e = SVFusionEngine::new(gpu_cfg);
    assert!(matches!(
        e.select_device(4096),
        crate::storage::vector::svfusion::types::Device::Gpu
    ));

    // Disk 分支：无 GPU、ssd_available 且候选 > gpu_batch_size*2
    let mut disk_cfg = config(4);
    disk_cfg.gpu_available = false;
    disk_cfg.ssd_available = true;
    let e = SVFusionEngine::new(disk_cfg.clone());
    assert!(matches!(
        e.select_device(4096),
        crate::storage::vector::svfusion::types::Device::Disk
    ));

    // 边界内回落 Cpu：ssd 开但候选不足阈值
    let e = SVFusionEngine::new(disk_cfg);
    assert!(matches!(
        e.select_device(100),
        crate::storage::vector::svfusion::types::Device::Cpu
    ));
}

#[test]
fn search_gpu_flag_on_small_candidates_falls_to_cpu() {
    // gpu_available=true 但候选 < gpu_batch_size/4 → 实际走 Cpu 路径，结果合法
    let mut gpu_cfg = config(4);
    gpu_cfg.gpu_available = true;
    gpu_cfg.ssd_available = false;
    let mut e = SVFusionEngine::new(gpu_cfg);
    e.insert(1u64, vec![1.0, 0.0, 0.0, 0.0]);
    let hits = e.search(&[1.0, 0.0, 0.0, 0.0], 1, 10);
    assert_eq!(hits.len(), 1);
    assert!(hits[0].1.is_finite());
    let s = e.stats();
    assert!(s.cpu_distance_count > 0, "小候选集走 CPU 路径");
}

#[test]
fn search_huge_candidates_ssd_on_hits_disk_path() {
    // 无 GPU、ssd 开、候选 > gpu_batch_size*2 → Disk 路径（batch_distance_disk，
    // 无 VectorStore 时回退内存读取），距离结果与 CPU 等价
    let mut disk_cfg = config(4);
    disk_cfg.gpu_available = false;
    disk_cfg.ssd_available = true;
    let mut e = SVFusionEngine::new(disk_cfg);
    for i in 0..2100u64 {
        e.insert(i, vec![i as f32, 0.0, 0.0, 1.0]);
    }
    let hits = e.search(&[0.0, 0.0, 0.0, 1.0], 3, 2100);
    assert_eq!(hits.len(), 3);
    assert!(hits.iter().all(|(_, d)| d.is_finite()));
    // 精确最近邻：id=0 距离最小（|0-0|+|1-1|=0）
    assert_eq!(hits[0].0, 0u64, "{hits:?}");
    assert!(e.stats().disk_prefetch_count > 0);
}

// ── Disk I/O 面（tokio 异步）──────────────────────────────

#[tokio::test]
async fn init_store_create_and_reopen_roundtrip() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("engine.svf");

    let mut e = SVFusionEngine::new(config(4));
    e.insert(1u64, vec![1.0, 2.0, 3.0, 4.0]);
    e.insert(2u64, vec![5.0, 6.0, 7.0, 8.0]);
    e.init_store(&path).await.expect("新建存储");
    assert!(e.store_info().is_some(), "init 后有磁盘面");

    e.persist_all().await.expect("持久化内存向量");
    let (dim, count) = e.store_info().unwrap();
    assert_eq!(dim, 4);
    assert_eq!(count, 2);

    // get_batch 走真实磁盘读
    let batch = e.get_batch_from_store(&[1, 2]).await.expect("批量读");
    assert_eq!(batch.len(), 2);
    assert_eq!(batch[&1u64], vec![1.0, 2.0, 3.0, 4.0]);

    // 未 init 的引擎 get_batch 报错（不走 unwrap panic）
    let e2 = SVFusionEngine::new(config(4));
    assert!(e2.get_batch_from_store(&[1]).await.is_err());
}

#[tokio::test]
async fn persist_all_without_store_path_is_noop() {
    let mut e = SVFusionEngine::new(config(4));
    e.persist_all().await.expect("无 store_path 时静默成功");
}

#[tokio::test]
async fn prefetch_stats_and_cache_size_without_ssd_are_none_zero() {
    let e = SVFusionEngine::new(config(4));
    assert!(e.prefetch_stats().await.is_none(), "无预取器返回 None");
    assert_eq!(e.prefetch_cache_size().await, 0);
}

#[tokio::test]
async fn ssd_enabled_engine_prefetcher_lifecycle() {
    let mut cfg = config(4);
    cfg.ssd_available = true;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("ssd_engine.svf");

    let mut e = SVFusionEngine::new(cfg);
    assert_eq!(e.prefetch_cache_size().await, 0);
    e.init_store(&path).await.expect("SSD 引擎初始化存储");
    e.insert(9u64, vec![0.5; 4]);
    e.persist_all().await.expect("落盘");

    // Disk 路径 search（带 prefetcher）：走 read_vectors_from_disk_or_cache 真实分支
    let hits = e.search(&[0.5, 0.5, 0.5, 0.5], 1, 10);
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].0, 9u64);

    e.clear_prefetch_cache().await;
    let _ = e.prefetch_stats().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn disk_search_with_real_store_reads_from_disk() {
    // init_store 后 search 大候选集（ssd+超大候选 → Disk 路径）：
    // batch_distance_disk → read_vectors_from_disk_or_cache 的 VectorStore
    // 真分支（prefetch_batch）——向量只 persist 到磁盘，内存 vectors 同名在但
    // 候选来自内存 keys；两路均应有有限距离
    let mut cfg = config(4);
    cfg.gpu_available = false;
    cfg.ssd_available = true;
    cfg.gpu_batch_size = 4; // 压低阈值：候选 > 8 即 Disk 分支
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("disk_read_engine.svf");

    let mut e = SVFusionEngine::new(cfg);
    for i in 0..20u64 {
        e.insert(i, vec![i as f32, 0.0, 0.0, 1.0]);
    }
    e.init_store(&path).await.expect("初始化");
    e.persist_all().await.expect("20 向量落盘");
    assert_eq!(e.store_info().unwrap().1, 20);

    let hits = e.search(&[5.0, 0.0, 0.0, 1.0], 3, 20);
    assert_eq!(hits.len(), 3);
    assert_eq!(hits[0].0, 5u64, "磁盘读回后最近邻仍精确: {hits:?}");
    assert!(e.stats().disk_prefetch_count > 0);
}

#[tokio::test(flavor = "multi_thread")]
async fn disk_search_with_store_huge_candidates_uses_vectorstore_prefetch() {
    // 2100 候选 × ssd：select_device → Disk；有 store → prefetch_batch 真分支
    let mut cfg = config(4);
    cfg.gpu_available = false;
    cfg.ssd_available = true;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("huge_disk_engine.svf");

    let mut e = SVFusionEngine::new(cfg);
    for i in 0..2100u64 {
        e.insert(i, vec![i as f32, 0.0, 0.0, 1.0]);
    }
    e.init_store(&path).await.expect("初始化");
    e.persist_all().await.expect("落盘");

    let hits = e.search(&[0.0, 0.0, 0.0, 1.0], 2, 2100);
    assert_eq!(hits[0].0, 0u64);
    let s = e.stats();
    assert!(s.disk_prefetch_count >= 2100, "disk prefetch 累计: {}", s.disk_prefetch_count);
}

#[test]
fn search_stats_ema_accumulates() {
    // EMA 延迟统计：首查直接赋值，后续 0.9/0.1 衰减——只锁有限性与累计次数
    let mut e = SVFusionEngine::new(config(4));
    e.insert(1u64, vec![1.0, 0.0, 0.0, 0.0]);
    let _ = e.search(&[1.0, 0.0, 0.0, 0.0], 1, 10);
    let _ = e.search(&[1.0, 0.0, 0.0, 0.0], 1, 10);
    let s = e.stats();
    assert_eq!(s.total_queries, 2);
    assert!(s.avg_latency_us.is_finite() && s.avg_latency_us >= 0.0);
}

#[test]
fn search_k_zero_returns_empty() {
    let mut e = SVFusionEngine::new(config(4));
    e.insert(1u64, vec![1.0, 0.0, 0.0, 0.0]);
    assert!(e.search(&[1.0, 0.0, 0.0, 0.0], 0, 10).is_empty());
}

#[test]
fn search_max_candidates_caps_collection() {
    // max_candidates 截断候选集：只返回 ≤k 个且距离有限
    let mut e = SVFusionEngine::new(config(4));
    for i in 0..50u64 {
        e.insert(i, vec![i as f32, 0.0, 0.0, 1.0]);
    }
    let hits = e.search(&[0.0, 0.0, 0.0, 1.0], 3, 10);
    assert!(hits.len() <= 3);
    assert!(hits.iter().all(|(_, d)| d.is_finite()));
}
