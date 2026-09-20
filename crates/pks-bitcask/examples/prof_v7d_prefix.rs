//! v7d: 文件名前缀 vs OpenOptions 延迟（§11.101 续）
//! v7c 锁定 OpenOptions::open 本身 ~281ms，且与 v7b(同 flags ~100µs) 唯一差异
//! 是文件名前缀 pksdb-mem- vs v7b-a-。假设：安全软件按文件名模式同步扫描。
//! 手段：同 flags、同目录，仅变前缀，各测 8 次。

use std::fs::OpenOptions;
use std::time::Instant;

fn bench_prefix(prefix: &str, n: usize) {
    let tmp = std::env::temp_dir();
    let pid = std::process::id();
    let mut total = std::time::Duration::ZERO;
    let mut samples = Vec::with_capacity(n);
    for i in 0..n {
        let p = tmp.join(format!("{prefix}{pid}-{i}"));
        let t = Instant::now();
        let f = OpenOptions::new()
            .create(true)
            .read(true)
            .append(true)
            .open(&p)
            .expect("open");
        let d = t.elapsed();
        drop(f);
        let _ = std::fs::remove_file(&p);
        total += d;
        samples.push(d);
    }
    let avg = total / n as u32;
    println!("  {prefix:<22} avg={avg:>10?}  samples={:?}", &samples[..n.min(4)]);
}

fn main() {
    println!("== v7d: 前缀效应（同 flags 同目录，n=8）==");
    bench_prefix("v7d-plain-", 8);
    bench_prefix("pksdb-mem-", 8);
    bench_prefix("pksdb-", 8);
    bench_prefix("mem-", 8);
    bench_prefix("db-", 8);
    bench_prefix("journal-", 8);
    bench_prefix("v7d-again-plain-", 8); // 二次对照，排除顺序效应
    println!("== v7d 完成 ==");
}
