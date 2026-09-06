//! CR-2026-09-06-D4 性能对比：WAL write_async 吞吐（修复前 vs 修复后）。
//! 独立可执行：cargo run --example 不合适，直接用 test --release --nocapture 跑。
use std::sync::Arc;
use std::time::Instant;

fn main() {
    let dir = tempfile::tempdir().unwrap();
    let wal_path = dir.path().join("perf.wal");
    let wal = Arc::new(
        pks_storage::wal::group_commit::GroupCommitWal::new(
            pks_storage::wal::types::WalConfig::new(&wal_path),
        )
        .unwrap(),
    );

    const THREADS: usize = 8;
    const PER_THREAD: usize = 20_000;
    let start = Instant::now();
    let handles: Vec<_> = (0..THREADS)
        .map(|t| {
            let wal = wal.clone();
            std::thread::spawn(move || {
                for i in 0..PER_THREAD {
                    let entry = pks_storage::wal::types::WalEntry::new(
                        pks_storage::wal::types::WalLsn(0),
                        pks_storage::wal::types::TxnId(t as u64),
                        pks_storage::wal::types::WalLsn(0),
                        pks_storage::wal::types::WalOpType::Insert,
                        "perf".to_string(),
                        i as i64,
                        vec![0u8; 64],
                    );
                    wal.write_async(entry).unwrap();
                }
            })
        })
        .collect();
    for h in handles {
        h.join().unwrap();
    }
    let elapsed = start.elapsed();
    let total = (THREADS * PER_THREAD) as f64;
    println!(
        "RESULT: threads={} per_thread={} elapsed_ms={} throughput={} ops/s",
        THREADS,
        PER_THREAD,
        elapsed.as_millis(),
        total / elapsed.as_secs_f64()
    );
}
