//! WAL 同步写成本归因：裸 fsync 地板 vs WAL 单线程 vs WAL 并发（group commit 摊薄）。
//!
//! 背景（oltp-track-validation-20261002.md 三臂基准）：UPDATE 慢的大头是每 op
//! 一次同步 wal.write()（C 臂 71 ops/s ≈ 14ms/op）。待分离的变量：
//! 1. 本机（Windows/FlushFileBuffers）裸 fsync 的毫秒数；
//! 2. WAL 管线自身开销（channel→后台线程→1ms 攒批窗→fsync→ack）；
//! 3. group commit 在并发写下的摊薄倍数（单线程 batch=1 是最坏情况）。

use std::io::Write;
use std::sync::Arc;
use std::time::Instant;

use pks_storage::wal::{GroupCommitWal, TxnId, WalConfig, WalEntry, WalLsn, WalOpType};

fn mk_entry(i: u64) -> WalEntry {
    // 模拟真实 UPDATE 条目体量（表名+key+~100B payload）
    WalEntry::new(
        WalLsn(0),
        TxnId(0),
        WalLsn(0),
        WalOpType::Update,
        "orders".to_string(),
        i as i64,
        vec![b'x'; 96],
    )
}

#[test]
fn wal_sync_cost_attribution() {
    // ── Arm 0：裸文件 append+sync_all 地板（同 tempdir 磁盘，与 WAL 同盘可比）──
    let dir = tempfile::tempdir().unwrap();
    let mut f = std::fs::File::create(dir.path().join("floor.bin")).unwrap();
    let buf = vec![0u8; 4096];
    const FLOOR_N: u64 = 200;
    let t = Instant::now();
    for _ in 0..FLOOR_N {
        f.write_all(&buf).unwrap();
        f.sync_all().unwrap();
    }
    let d = t.elapsed();
    println!(
        "[attribution] Arm0 裸 append+sync_all: {:.2} ms/flush ({:.0} flush/s)",
        d.as_secs_f64() * 1000.0 / FLOOR_N as f64,
        FLOOR_N as f64 / d.as_secs_f64()
    );
    drop(f);

    // ── Arm 1：WAL 单线程同步写（batch=1 最坏情况）──
    let wal = GroupCommitWal::new(WalConfig::new(dir.path().join("w1.wal"))).unwrap();
    const N: u64 = 300;
    let t = Instant::now();
    for i in 0..N {
        wal.write(mk_entry(i)).unwrap();
    }
    let d1 = t.elapsed();
    println!(
        "[attribution] Arm1 WAL 单线程同步写: {:.2} ms/op ({:.0} ops/s)",
        d1.as_secs_f64() * 1000.0 / N as f64,
        N as f64 / d1.as_secs_f64()
    );
    drop(wal);

    // ── Arm 2：WAL 8 线程并发同步写（group commit 应摊薄 fsync）──
    let wal = Arc::new(GroupCommitWal::new(WalConfig::new(dir.path().join("w2.wal"))).unwrap());
    const THREADS: u64 = 8;
    let per = N; // 每线程同量，总 2400 op
    let t = Instant::now();
    let handles: Vec<_> = (0..THREADS)
        .map(|tid| {
            let wal = wal.clone();
            std::thread::spawn(move || {
                for i in 0..per {
                    wal.write(mk_entry(tid * per + i)).unwrap();
                }
            })
        })
        .collect();
    for h in handles {
        h.join().unwrap();
    }
    let d2 = t.elapsed();
    let total = THREADS * per;
    println!(
        "[attribution] Arm2 WAL 8线程并发同步写: {:.2} ms/op 均摊 ({:.0} ops/s, 总 {} op / {:.1}s)",
        d2.as_secs_f64() * 1000.0 / total as f64,
        total as f64 / d2.as_secs_f64(),
        total,
        d2.as_secs_f64()
    );
    drop(wal);
}
