//! v7b: 精确定位 Journal::open_memory 283ms 的归属（§11.101 续）
//! v7 发现 tempfile 仅 75µs 但 Journal 稳态 283ms——嫌疑集中在 Mmap::map 或
//! OpenOptions::open。逐层对照：
//! A. OpenOptions::open + metadata（无 mmap）
//! B. tempfile + Mmap::map（隔离映射成本）
//! C. Journal::open(path, OnFlush) 全链对照（含 drop 计时分开测）
//! D. drop Journal 计时（delete_on_drop 的 remove_file 是否拖慢下一次）

use std::fs::OpenOptions;
use std::time::Instant;

fn main() {
    let tmp = std::env::temp_dir();

    // A. OpenOptions + metadata
    println!("-- A: OpenOptions::open+metadata x10 --");
    for i in 0..10 {
        let p = tmp.join(format!("v7b-a-{}-{i}", std::process::id()));
        let t = Instant::now();
        let f = OpenOptions::new().create(true).read(true).append(true).open(&p).expect("open");
        let _len = f.metadata().expect("meta").len();
        println!("  A[{i}] = {:?}", t.elapsed());
        drop(f);
        let _ = std::fs::remove_file(&p);
    }

    // B. tempfile + Mmap::map
    println!("-- B: tempfile+Mmap::map x10 --");
    for i in 0..10 {
        let t = Instant::now();
        let f = tempfile::tempfile().expect("tf");
        let d_create = t.elapsed();
        let t = Instant::now();
        // SAFETY: f 是由 tempfile 创建且可读的临时文件，映射期间不会被截断或 resize；
        // 后续访问由 mmap 自身边界（mmap.len()）保护，无悬垂指针。
        let m = unsafe { memmap2::Mmap::map(&f) }.expect("mmap");
        let d_map = t.elapsed();
        drop((m, f));
        println!("  B[{i}] = create={d_create:?} map={d_map:?}");
    }

    // C+D. Journal 全链 open 与 drop 分开计时
    println!("-- C/D: Journal::open_memory open与drop分开 x8 --");
    for i in 0..8 {
        let t = Instant::now();
        let j = pks_bitcask::bitcask::journal::Journal::open_memory().expect("j");
        let d_open = t.elapsed();
        let t = Instant::now();
        drop(j);
        let d_drop = t.elapsed();
        println!("  C/D[{i}] = open={d_open:?} drop={d_drop:?}");
    }

    println!("== v7b 完成 ==");
}
