//! 坏/好对照演示：loom 枚举如何抓"调度敏感 bug"（plan41 W1-1 验收演示）。
//!
//! 场景 = read-modify-write 竞态（与主仓 rollback phantom 同类：非原子的
//! "读旧值→写新值"交错时丢对方更新）：
//! - `broken_rmw_loses_update`：两个线程 load 后各自 +1 再 store——存在
//!   "都读到 0、都写 1"的交错，终值 1 ≠ 期望 2。loom 穷举枚举**必然**命中并
//!   给出最小反例 interleaving；普通压测（std 冒烟）大概率错过这个窗口。
//! - `cas_rmw_is_correct`     ：CAS 循环（compare_exchange）同场景——
//!   全部交错下终值恒等于 2，枚举穷举通过 = 正确性证明（不只是"没测出问题"）。
//!
//! 这对对照就是差距 7（rollback phantom）的验证模式：修复前模型必红、
//! 修复后模型全绿，绿的含义是"对全交错成立"，而非"对复现序列成立"。

use loom::sync::atomic::{AtomicU64, Ordering};
use loom::sync::Arc;
use loom::thread;

/// 坏模型：非原子 RMW。#[ignore] 保住——它是"被证伪的 bug 标本"，
/// 只在演示/回归对照时显式 `--ignored` 跑（预期 panic + 打印反例）。
#[test]
#[ignore = "bug 标本：演示 loom 枚举抓丢更新，预期失败（见模块注释）"]
fn broken_rmw_loses_update() {
    loom::model(|| {
        let counter = Arc::new(AtomicU64::new(0));

        let c1 = Arc::clone(&counter);
        let h1 = thread::spawn(move || {
            let v = c1.load(Ordering::SeqCst); // ① 读
            c1.store(v + 1, Ordering::SeqCst); // ② 写（①②之间可被插入）
        });
        let c2 = Arc::clone(&counter);
        let h2 = thread::spawn(move || {
            let v = c2.load(Ordering::SeqCst);
            c2.store(v + 1, Ordering::SeqCst);
        });
        h1.join().unwrap();
        h2.join().unwrap();

        assert_eq!(counter.load(Ordering::SeqCst), 2, "存在丢更新交错");
    });
}

/// 好模型：CAS 循环——全交错枚举下终值恒为 2，loom 通过 = 穷举证明。
#[test]
fn cas_rmw_is_correct() {
    loom::model(|| {
        let counter = Arc::new(AtomicU64::new(0));

        fn bump(c: &AtomicU64) {
            loop {
                let v = c.load(Ordering::SeqCst);
                if c.compare_exchange(v, v + 1, Ordering::SeqCst, Ordering::SeqCst)
                    .is_ok()
                {
                    return;
                }
                // Err = 被抢：重读重试
            }
        }

        let c1 = Arc::clone(&counter);
        let h1 = thread::spawn(move || bump(&c1));
        let c2 = Arc::clone(&counter);
        let h2 = thread::spawn(move || bump(&c2));
        h1.join().unwrap();
        h2.join().unwrap();

        assert_eq!(counter.load(Ordering::SeqCst), 2, "CAS 全交错不丢更新");
    });
}

/// fetch_add 单指令原语同场景（生产代码实际用的形态）——同构对照第三形态。
#[test]
fn fetch_add_is_correct() {
    loom::model(|| {
        let counter = Arc::new(AtomicU64::new(0));

        let c1 = Arc::clone(&counter);
        let h1 = thread::spawn(move || {
            c1.fetch_add(1, Ordering::SeqCst);
        });
        let c2 = Arc::clone(&counter);
        let h2 = thread::spawn(move || {
            c2.fetch_add(1, Ordering::SeqCst);
        });
        h1.join().unwrap();
        h2.join().unwrap();

        assert_eq!(counter.load(Ordering::SeqCst), 2);
    });
}
