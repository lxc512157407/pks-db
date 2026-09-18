//! 一次性 profiling 工具（§11.87 open_memory perf 债）——跑完即删。
//! 现象锚定：open_memory 耗时逐轮递增（5.8→12→15.3→18.3s）——累积性堆积。
//! 本探针：多轮下并行采集 线程数/内存/句柄 三指标，定位堆积物。

use std::time::Instant;

fn proc_mem_mb() -> (u64, u64, u64) {
    // (WorkingSet MB, 线程数, 句柄数)——Windows 经 toolhelp 快照太重，
    // 用 PowerShell 外部调用一次；这里简化为线程数经 std 无门——改用
    // 输出 rss 不可得时的占位。实际用 tasklist 外部查询。
    (0, 0, 0)
}

fn main() {
    let n: usize = std::env::args()
        .nth(1)
        .and_then(|s| s.parse::<usize>().ok())
        .unwrap_or(6);
    println!("== open_memory 累积性定位（{n} 轮）==");
    let mut dbs = Vec::new();
    for i in 0..n {
        let t0 = Instant::now();
        let db = pks_engine::PksDb::open_memory().expect("open failed");
        let d = t0.elapsed();
        // 阶段 A：保留实例（模拟 proptest 连续 case 的持有窗口）
        println!("round {i}: open={d:?}");
        dbs.push(db);
        // 每 2 轮输出进程快照（外部队列 tasklist /procinfo 由 shell 侧配合）
        if i % 2 == 1 {
            let _ = proc_mem_mb();
            println!("  (snapshot point {i})");
        }
    }
    // 阶段 B：全部 drop 后再开一个——区分"实例持有堆积"vs"全局静态累积"
    drop(dbs);
    let t0 = Instant::now();
    let db = pks_engine::PksDb::open_memory().expect("open failed");
    println!("after drop-all: open={:?}", t0.elapsed());
    drop(db);
    // 阶段 C：立即再开（无 drop 间隔）
    let t0 = Instant::now();
    let _ = pks_engine::PksDb::open_memory().expect("open failed");
    println!("immediate next: open={:?}", t0.elapsed());
}
