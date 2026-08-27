//! 流自身吞吐探针：LazyChunkStream 在 v4d 数据集上的单/多消费者排空速度。
//!
//! 对照锚点（SF=50 v4d lineitem 单线程分相计时）：
//! - Q1 6 列投影懒解压 = 3985ms（纯串行逐块读）
//! - 端到端 Q1 = 5020ms（DataFusion 32 分区）
//!
//! 探针回答两个问题：
//! A. 单消费者排空整表 ≈ ?（若 ≈ 串行 → 块间批量并行没兑现）
//! B. N 线程并发取块 ≈ ?（多分区 work-stealing 的天花板在哪）
//!
//! 用法：cargo run --release --example probes_stream_throughput --features manual-bench,datafusion-integration -- <data_dir> [threads]

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Instant;

const Q1_FIELDS: &[&str] = &[
    "l_returnflag",
    "l_linestatus",
    "l_quantity",
    "l_extendedprice",
    "l_discount",
    "l_tax",
];

fn drain(
    pax: &pks_db::storage::PaxBackend,
    fields: &[String],
    hints: &HashMap<String, pks_db::storage::pks_backend::RangeHint>,
) -> (usize, usize, f64) {
    let (stream, _parts) = pax
        .lazy_chunk_stream("lineitem", fields, hints)
        .expect("lazy_chunk_stream")
        .expect("lazy 表");
    let t = Instant::now();
    let mut rows = 0usize;
    let mut chunks = 0usize;
    while let Some(res) = stream.next_chunk() {
        rows += res.expect("decode").num_rows();
        chunks += 1;
    }
    ((rows), chunks, t.elapsed().as_secs_f64() * 1000.0)
}

fn drain_concurrent(
    pax: &pks_db::storage::PaxBackend,
    fields: &[String],
    hints: &HashMap<String, pks_db::storage::pks_backend::RangeHint>,
    threads: usize,
) -> (usize, usize, f64) {
    let (stream, _parts) = pax
        .lazy_chunk_stream("lineitem", fields, hints)
        .expect("lazy_chunk_stream")
        .expect("lazy 表");
    let stream = Arc::new(stream);
    let t = Instant::now();
    let handles: Vec<_> = (0..threads)
        .map(|_| {
            let st = Arc::clone(&stream);
            std::thread::spawn(move || {
                let mut rows = 0usize;
                let mut chunks = 0usize;
                while let Some(res) = st.next_chunk() {
                    rows += res.expect("decode").num_rows();
                    chunks += 1;
                }
                (rows, chunks)
            })
        })
        .collect();
    let mut rows = 0usize;
    let mut chunks = 0usize;
    for h in handles {
        let (r, c) = h.join().expect("join");
        rows += r;
        chunks += c;
    }
    (rows, chunks, t.elapsed().as_secs_f64() * 1000.0)
}

fn main() {
    let dir = std::env::args()
        .nth(1)
        .unwrap_or_else(|| "benches/tpch_data_v4d/50".into());
    let threads: usize = std::env::args()
        .nth(2)
        .and_then(|t| t.parse().ok())
        .unwrap_or(32);

    let db = pks_db::engine::PksDb::open_path_lazy(std::path::Path::new(&dir))
        .unwrap_or_else(|e| panic!("open 失败: {e:?}"));
    let storage = db.storage();
    let pax = storage
        .as_any()
        .downcast_ref::<pks_db::storage::PaxBackend>()
        .expect("PaxBackend downcast");
    let hints: HashMap<String, pks_db::storage::pks_backend::RangeHint> = HashMap::new();
    let fields: Vec<String> = Q1_FIELDS.iter().map(|s| s.to_string()).collect();

    // 第 1 遍暖页缓存 + 解除分配抖动
    let (r1, c1, ms1) = drain(pax, &fields, &hints);
    println!(
        "暖机遍:   chunks={c1} rows={r1} {ms1:.0}ms（页缓存预热）"
    );

    // A. 单消费者（第 2 遍，稳态）
    let (r, c, ms) = drain(pax, &fields, &hints);
    println!(
        "A 单消费者: chunks={c} rows={r} {ms:.0}ms （对照：串行地板 3985ms）"
    );

    // B. N 并发消费者（稳态）
    let (r, c, ms) = drain_concurrent(pax, &fields, &hints, threads);
    println!(
        "B {threads} 并发: chunks={c} rows={r} {ms:.0}ms （work-stealing 天花板）"
    );
}
