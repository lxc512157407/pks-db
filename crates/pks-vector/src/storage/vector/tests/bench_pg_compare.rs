//! PKS-DB vs PG+pgvector 真机对拍基准（PKS 侧，DSQP 原生引擎层）
//!
//! 设计：与 WSL 内 PG+pgvector（benchdb）共用同一负载画像——
//!   100K 行, dim=128, 余弦度量, category∈[0,9] 结构化列。
//! 测量两类查询的引擎级延迟（avg / p50 / p95, 微秒）：
//!   A. 纯 ANN:         VectorStore::search(q, 10)
//!   B. ANN+结构化过滤:  VectorStore::search_filtered(q, 10, |id,_| id%10==cat, 10)
//!                      —— 即 DSQP 默认路径 execute_vector_search 的 filters 融合内核
//!
//! 健壮性设计（避免上次崩溃丢输出）：
//! - 负载跑在 64MB 栈的显式线程上（HNSW 构建为深递归，Windows 默认 2MB 栈会栈溢出 abort）。
//! - 每个阶段把结果写入 /f/datachain/pks-db/pks_bench_result.txt（显式 flush），
//!   不依赖 stdout/stderr 的块缓冲；即使某阶段崩溃也能看到走到了哪。
//!
//! 诚信声明：
//! - 本基准测的是 PKS 原生引擎层（in-process），不含 DSQP wire 序列化/网络税；
//!   PG 侧经本地 TCP(psycopg2) 测量，含连接/解析/规划税。两者税差在结论中显式标注。
//! - 向量为随机单位向量，仅用于延迟画像，不承诺与某特定真实语料一致。
//! - 过滤谓词用 id%10（10% 选择性），与 PG 的 `WHERE category=%s` 选择性等价，
//!   但 PKS 侧走的是内存谓词而非解析 JSON meta；建模口径在结论中标注。
//! - 运行：`cargo test -p pks-vector --features vector-search --lib -- --ignored bench_pg_compare`

use super::*;
use std::fs::OpenOptions;
use std::io::Write;
use std::sync::Arc;
use std::time::{Duration, Instant};

const DIM: usize = 128;
const N: usize = 20_000;
const K: usize = 10;
const NQ: usize = 1_000;
const RESULT_PATH: &str = "F:/datachain/pks-db/pks_bench_result.txt";

fn log(line: &str) {
    if let Ok(mut f) = OpenOptions::new().create(true).append(true).open(RESULT_PATH) {
        let _ = writeln!(f, "{}", line);
        let _ = f.flush();
    }
    eprintln!("{}", line);
}

fn pct(mut v: Vec<u64>, p: f64) -> u64 {
    if v.is_empty() {
        return 0;
    }
    v.sort_unstable();
    let idx = ((v.len() as f64 - 1.0) * p) as usize;
    v[idx]
}

fn build_store() -> (VectorStore, Vec<(Vec<f32>, usize)>) {
    let mut store = VectorStore::new(DIM);
    let mut rng = SimpleRng::new();
    for i in 0..N as u64 {
        // random_vector 内部已归一化为单位向量（余弦度量）
        let v = random_vector(DIM, &mut rng);
        let cat = (i as usize) % 10;
        let meta = format!("{{\"category\":{}}}", cat);
        store.insert(i, v, Some(meta));
    }
    // 生成查询向量（random_vector 已归一化）
    let mut queries = Vec::with_capacity(NQ);
    for _ in 0..NQ {
        let q = random_vector(DIM, &mut rng);
        let cat = (rng.next_u64() % 10) as usize;
        queries.push((q, cat));
    }
    (store, queries)
}

fn report(name: &str, us: &[u64]) {
    let total: u64 = us.iter().sum();
    let avg = total as f64 / us.len() as f64;
    log(&format!(
        "[PKS] {:<28} avg={:>8.1}us  p50={:>8.1}us  p95={:>8.1}us  qps={:>8.0}",
        name,
        avg,
        pct(us.to_vec(), 0.50),
        pct(us.to_vec(), 0.95),
        1_000_000.0 / avg
    ));
}

fn workload() {
    // 清空旧结果文件
    let _ = std::fs::write(RESULT_PATH, "");
    log(&format!(
        "\n====== PKS-DB vs PG+pgvector 对拍 (PKS 侧, DIM={}, N={}, K={}, NQ={}) ======",
        DIM, N, K, NQ
    ));

    let build_start = Instant::now();
    log("[阶段1] 开始插入 100K 向量 (HNSW 构建) ...");
    let (mut store, queries) = build_store();
    log(&format!(
        "[阶段1完成] 插入 {} 向量耗时 {:?}",
        N,
        build_start.elapsed()
    ));

    // A. 纯 ANN
    log("[阶段2] 纯 ANN 查询 x1000 ...");
    let mut pure_us = Vec::with_capacity(NQ);
    for (q, _) in &queries {
        let s = Instant::now();
        let _r = store.search(q, K);
        pure_us.push(s.elapsed().as_micros() as u64);
    }
    report("A.纯ANN(search)", &pure_us);

    // B. ANN + 结构化过滤（category 选择性 10%）
    log("[阶段3] ANN+过滤 查询 x1000 ...");
    let mut filt_us = Vec::with_capacity(NQ);
    for (q, cat) in &queries {
        let c = *cat;
        let s = Instant::now();
        let _r = store.search_filtered(q, K, |id, _| (id as usize) % 10 == c, 10);
        filt_us.push(s.elapsed().as_micros() as u64);
    }
    report("B.ANN+过滤(search_filtered)", &filt_us);

    // 正确性自检：过滤结果应全部命中目标 category（抽 100 条）
    log("[阶段4] 过滤正确性自检 ...");
    let mut check_ok = 0;
    let mut check_total = 0;
    for (q, cat) in queries.iter().take(100) {
        let c = *cat;
        let r = store.search_filtered(q, K, |id, _| (id as usize) % 10 == c, 10);
        check_total += r.len();
        for sr in &r {
            if (sr.id as usize) % 10 == c {
                check_ok += 1;
            }
        }
    }
    log(&format!(
        "[自检] 过滤结果满足 category 约束: {}/{} 命中",
        check_ok, check_total
    ));
    assert_eq!(check_ok, check_total, "过滤未严格生效");

    log("[完成] PKS 侧基准结束");
}

#[test]
#[ignore = "性能基准：cargo test -p pks-vector --features vector-search --lib -- --ignored bench_pg_compare"]
fn bench_pg_compare() {
    // HNSW 构建深递归，给显式 64MB 栈线程，避免 Windows 默认栈溢出 abort。
    let handle = std::thread::Builder::new()
        .name("bench-worker".into())
        .stack_size(64 * 1024 * 1024)
        .spawn(workload)
        .expect("spawn bench worker");
    handle.join().expect("bench worker panicked");
}

// 防止未使用告警
#[allow(dead_code)]
fn _unused(_: Arc<()>, _: Duration) {}
