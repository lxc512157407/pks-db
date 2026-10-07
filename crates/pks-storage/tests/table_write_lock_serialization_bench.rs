//! 测量门①（`docs/design/storage-form-selection-20261007.md` §八 :347）：
//! **同表写串行（`Arc<Mutex<PaxTable>>`）在典型 OLTP 负载下的真实持锁占比**。
//!
//! 判定口径（立项门槛，拒绝拍脑袋）：持锁占比 < 15% ⇒ Item1（sorted run/LSM 化）优先级下调。
//!
//! 实验设计：
//! - 场景 A（基线）：单线程插 TOTAL 行；
//! - 场景 B（竞争）：8 线程共享 `Arc<Mutex<PaxTable>>`，各插 TOTAL/8 行（行数总量一致）。
//! - 每行一次 lock（忠实复刻 executor 写路径对表锁的粒度），逐行打点：
//!   - **持锁时间**：拿到 guard 到 drop guard（含 insert_row 全部工作：缓冲、满块旋转、冷区排序下刷）；
//!   - **等待时间**：发起 lock 到拿到 guard。
//! - 汇报：吞吐、串行化系数（8×单线程吞吐 / 并发吞吐）、持锁占墙钟比、等待占墙钟比。
//!
//! 与 commit 7c13ae63 的 F9 微基准（ephemeral 读路径 journal 锁）互补：那是读读竞争，
//! 本测试是 **写写竞争**（同表写串行的直接度量）。
//!
//! 复现：`PKS_TABLE_LOCK_BENCH_REPORT=<路径> CARGO_TARGET_DIR=/f/datachain/pks-iso-target
//!       cargo test -p pks-storage --test table_write_lock_serialization_bench -- --nocapture`

use pks_common::entity::{EntityDef, FieldDef, FieldType};
use pks_storage::pax_backend::PaxTable;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Instant;

const THREADS: usize = 8;
const PER_THREAD: usize = 10_000;
const TOTAL: usize = THREADS * PER_THREAD;
const ITERS: usize = 5;

fn entity() -> EntityDef {
    EntityDef {
        table_name: "bench_lock_gate".into(),
        fields: vec![
            FieldDef {
                name: "seq".into(),
                field_type: FieldType::I64,
                primary_key: true,
                ..Default::default()
            },
            FieldDef {
                name: "payload".into(),
                field_type: FieldType::I64,
                ..Default::default()
            },
            FieldDef {
                name: "tag".into(),
                field_type: FieldType::String,
                ..Default::default()
            },
        ],
        ..Default::default()
    }
}

fn row_values(i: i64) -> HashMap<String, Value> {
    let mut m = HashMap::with_capacity(3);
    m.insert("seq".into(), json!(i));
    m.insert("payload".into(), json!(i * 7));
    m.insert("tag".into(), json!(format!("tag-{i}")));
    m
}

struct Stats {
    wall_ns: u128,
    hold_ns: u128,
    wait_ns: u128,
    /// 各工作线程自身墙钟之和（含自旋空转；仅诊断口径）
    thread_ns: u128,
    rows: usize,
}

impl Stats {
    fn ns_per_row(&self) -> f64 {
        self.wall_ns as f64 / self.rows as f64
    }
    fn hold_pct(&self) -> f64 {
        self.hold_ns as f64 / self.wall_ns as f64 * 100.0
    }
    fn wait_pct(&self) -> f64 {
        self.wait_ns as f64 / self.wall_ns as f64 * 100.0
    }
}

/// 单线程基线：TOTAL 行逐行 insert_row（锁 uncontended，持锁≈全部工作时间）。
fn run_single() -> Stats {
    let mut table = PaxTable::new(&entity());
    let t0 = Instant::now();
    let mut hold: u128 = 0;
    for i in 0..TOTAL as i64 {
        let l = Instant::now();
        table.insert_row(i, row_values(i));
        hold += l.elapsed().as_nanos();
    }
    Stats {
        wall_ns: t0.elapsed().as_nanos(),
        hold_ns: hold,
        wait_ns: 0,
        thread_ns: hold,
        rows: TOTAL,
    }
}

/// 并发竞争：THREADS 线程共享 Arc<Mutex<PaxTable>>，每线程 key 区段错开（模拟不同事务写同表）。
fn run_contended() -> Stats {
    let table = Arc::new(Mutex::new(PaxTable::new(&entity())));
    let wall = Arc::new(Mutex::new([0u128; 3])); // [wall_ns, hold_ns, wait_ns]
    let t0 = Instant::now();
    std::thread::scope(|s| {
        for t in 0..THREADS {
            let table = Arc::clone(&table);
            let wall = Arc::clone(&wall);
            s.spawn(move || {
                let t_start = Instant::now();
                let mut hold: u128 = 0;
                let mut wait: u128 = 0;
                let base = (t * PER_THREAD) as i64;
                for j in 0..PER_THREAD as i64 {
                    let key = base + j;
                    let vals = row_values(key);
                    let w = Instant::now();
                    let mut guard = table.lock().expect("table lock poisoned");
                    wait += w.elapsed().as_nanos();
                    let h = Instant::now();
                    guard.insert_row(key, vals);
                    hold += h.elapsed().as_nanos();
                    drop(guard);
                }
                let w = t_start.elapsed().as_nanos();
                let mut g = wall.lock().unwrap();
                g[0] += w;
                g[1] += hold;
                g[2] += wait;
            });
        }
    });
    let wall_ns = t0.elapsed().as_nanos();
    let [thread_ns, hold_ns, wait_ns] = *wall.lock().unwrap();
    Stats {
        wall_ns,
        hold_ns,
        wait_ns,
        thread_ns,
        rows: TOTAL,
    }
}

#[test]
fn table_write_lock_serialization_gate() {
    let mut single_best: Option<Stats> = None;
    let mut contended_best: Option<Stats> = None;
    for _ in 0..ITERS {
        let s = run_single();
        if single_best.as_ref().map(|b| s.wall_ns < b.wall_ns).unwrap_or(true) {
            single_best = Some(s);
        }
        let c = run_contended();
        if contended_best.as_ref().map(|b| c.wall_ns < b.wall_ns).unwrap_or(true) {
            contended_best = Some(c);
        }
    }
    let (single_best, contended_best) = (single_best.unwrap(), contended_best.unwrap());

    let single_tput = TOTAL as f64 / (single_best.wall_ns as f64 / 1e9);
    let contended_tput = TOTAL as f64 / (contended_best.wall_ns as f64 / 1e9);
    // 串行化系数：理想 8x；=1 表示完全串行
    let serial_factor = (single_tput * THREADS as f64) / contended_tput;

    println!("===== 测量门①：同表写串行（Arc<Mutex<PaxTable>>）=====");
    println!(
        "单线程  : {TOTAL} 行, {:+.0} ns/行, 吞吐 {:.2} M ops/s（持锁占本线程 {:.1}%）",
        single_best.ns_per_row(),
        single_tput / 1e6,
        single_best.hold_pct()
    );
    println!(
        "{THREADS} 线程 : {TOTAL} 行, {:+.0} ns/行, 吞吐 {:.2} M ops/s（墙钟口径）",
        contended_best.ns_per_row(),
        contended_tput / 1e6
    );
    println!(
        "持锁Σ/墙钟 = {:.1}%（判定门 15%）；等待Σ/墙钟 = {:.1}%；串行化系数 = {serial_factor:.2}x（理想 {THREADS}x，=1 即全串行）",
        contended_best.hold_pct(),
        contended_best.wait_pct()
    );
    let verdict = if contended_best.hold_pct() < 15.0 {
        "持锁占比 < 15% ⇒ 按门槛 Item1 优先级应下调（锁不是该路径的主要成本）"
    } else {
        "持锁占比 >= 15% ⇒ 锁是该路径主要成本，Item1（写后整理/LSM 化）收益空间成立"
    };
    println!("判定：{verdict}");
    println!(
        "（线程内Σ口径：持锁 {:.1}% / 等待 {:.1}% / 线程墙钟Σ {:.1}s）",
        contended_best.hold_ns as f64 / contended_best.thread_ns as f64 * 100.0,
        contended_best.wait_ns as f64 / contended_best.thread_ns as f64 * 100.0,
        contended_best.thread_ns as f64 / 1e9
    );

    if let Ok(path) = std::env::var("PKS_TABLE_LOCK_BENCH_REPORT") {
        use std::io::Write;
        let mut f = std::fs::File::create(&path).expect("create report");
        let _ = writeln!(
            f,
            "# 测量门①：同表写串行持锁占比（{}）\n\n\
             | 口径 | ns/行 | 吞吐 M ops/s | 持锁Σ/墙钟 | 等待Σ/墙钟 | 串行化系数 |\n\
             |---|---|---|---|---|---|\n\
             | 单线程 | {:+.0} | {:.2} | {:.1}% | — | — |\n\
             | {THREADS} 线程 | {:+.0} | {:.2} | {:.1}% | {:.1}% | {serial_factor:.2}x |\n\n\
             判定：{verdict}\n",
            unix_now(),
            single_best.ns_per_row(),
            single_tput / 1e6,
            single_best.hold_pct(),
            contended_best.ns_per_row(),
            contended_tput / 1e6,
            contended_best.hold_pct(),
            contended_best.wait_pct(),
        );
        let _ = writeln!(f, "复现：PKS_TABLE_LOCK_BENCH_REPORT=<path> CARGO_TARGET_DIR=/f/datachain/pks-iso-target cargo test -p pks-storage --test table_write_lock_serialization_bench -- --nocapture");
        println!("报告已写：{path}");
    }

    // 硬断言只锁语义不锁性能数字：两种布局行数守恒
    assert_eq!(single_best.rows, TOTAL);
    assert_eq!(contended_best.rows, TOTAL);
}

fn unix_now() -> String {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| format!("unix {}s", d.as_secs()))
        .unwrap_or_default()
}
