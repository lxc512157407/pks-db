//! v7c: 复刻 Journal::open(OnFlush) 序列逐行计时（§11.101 续）
//! v7b 排除了 OpenOptions(~100µs)/tempfile(~80µs)/mmap(~8µs)/JournalWriter(µs)，
//! 但 Journal::open_memory 实测 ~281ms。复刻相同序列逐行计时，暴露差异点。

use std::fs::{File, OpenOptions};
use std::time::Instant;

fn main() {
    let tmp = std::env::temp_dir();
    let pid = std::process::id();

    println!("== v7c: 复刻 Journal::open(OnFlush) 逐行 x8 ==");
    for i in 0..8 {
        let path = tmp.join(format!(
            "pksdb-mem-{pid}-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos()
        ));

        let t0 = Instant::now();
        let file: File = OpenOptions::new()
            .create(true)
            .read(true)
            .append(true)
            .open(&path)
            .expect("open");
        let d_open = t0.elapsed();

        let t1 = Instant::now();
        let write_pos = file.metadata().expect("meta").len();
        let d_meta = t1.elapsed();

        let t2 = Instant::now();
        let empty_file = tempfile::tempfile().expect("tf");
        let d_tf = t2.elapsed();

        let t3 = Instant::now();
        // SAFETY: empty_file 是由 tempfile 创建且可读的临时文件，映射期间不会被截断或
        // resize；后续访问通过 mmap 自身边界（mmap.len()）保护，不存在悬垂指针。
        let mmap = unsafe { memmap2::Mmap::map(&empty_file) }.expect("mmap");
        let d_map = t3.elapsed();

        let t4 = Instant::now();
        let writer_buf: Vec<u8> = Vec::with_capacity(256 * 1024);
        let d_writer = t4.elapsed();

        let t5 = Instant::now();
        drop((mmap, writer_buf, file));
        let _ = std::fs::remove_file(&path);
        let d_drop = t5.elapsed();

        println!(
            "  [{i}] open={d_open:?} meta={d_meta:?} (wp={write_pos}) tempfile={d_tf:?} mmap={d_map:?} writer={d_writer:?} drop+rm={d_drop:?}"
        );
    }

    // 对照：真实 Journal::open_memory 同轮测量，确认环境一致
    println!("-- 对照：真实 Journal::open_memory x4 --");
    for i in 0..4 {
        let t = Instant::now();
        let j = pks_bitcask::bitcask::journal::Journal::open_memory().expect("j");
        let d = t.elapsed();
        drop(j);
        println!("  real[{i}] = {d:?}");
    }

    println!("== v7c 完成 ==");
}
