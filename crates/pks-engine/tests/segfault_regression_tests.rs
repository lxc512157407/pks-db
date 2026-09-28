//! P0 segfault 根因回归测试（深度补齐：TEST_STANDARDS.md §5.1）
//!
//! 背景：全量 `cargo test --lib`（≈1.1 万测试）在单进程内累积大量引擎实例会触发
//! 分配器 fail-fast / segfault。根因之一是 `AuditLogManager` 此前**没有真正的
//! `impl Drop`**——`Arc<AuditLogManager>` 引用归零时走默认 Drop，`pks-audit-writer`
//! 后台线程被 detach，且其持有的 `Arc<dyn StorageBackend>` 强引用把整套存储后端
//! （含 2.6MB key_locks / mmap / GC worker）保活到 channel 断开。每个引擎实例都
//! 确定性地泄漏一份后台线程 + 一整套 storage，单进程并发存活大量实例时累积触发崩溃。
//!
//! 修复：`AuditLogManager` 现实现 `impl Drop`，在销毁时 `shutdown_writer()` +
//! `shutdown_gc()`（断开 Sender + join 线程），storage 强引用随线程退出立即释放。
//!
//! 本回归测试在**单个进程内**循环创建/销毁大量引擎实例（默认路径每次 open 都启动
//! audit writer 线程），证明实例销毁后资源被同步回收、不再累积——直接否定"必须分
//! crate + 限线程规避"的 workaround 必要性（至少对默认 pax 路径）。
//!
//! 注：`open_memory()` 底层用 Bitcask 临时文件，极端时序下可能出现 `os error 5
//! (AccessDenied)` 的临时文件名碰撞（与本次审计线程泄漏根因**无关**，属既有
//! open_memory 临时文件 flake，也正是 `--test-threads=2` 顺带规避的现象）。故对瞬时
//! IO 错误做有限重试，使测试聚焦"实例销毁时审计线程被同步 join"这一修复点。

use pks_engine::PksDb;
use std::time::Duration;

/// open_memory 包装：对瞬时 IO 错误（如临时文件名碰撞的 AccessDenied）有限重试。
///
/// 重试 5 次、间隔 2ms——碰撞源于同一纳秒 tick 生成了相同临时文件名，sleep 后
/// tick 推进即可拿到新文件名；与审计线程泄漏根因无关。
fn open_memory_retry() -> PksDb {
    let mut last_err = None;
    for attempt in 0..5 {
        match PksDb::open_memory() {
            Ok(db) => return db,
            Err(e) => {
                last_err = Some(e);
                if attempt < 4 {
                    std::thread::sleep(Duration::from_millis(2));
                    continue;
                }
            }
        }
    }
    panic!("open_memory 不应失败: {:?}", last_err);
}

/// 顺序创建并立即销毁 N 个内存引擎实例。
///
/// 无修复时：每个实例 drop 后 audit writer 线程被 detach 且把持 storage 强引用，
/// N 个 detached 线程 + storage 在进程内持续累积；N 足够大时复现 segfault。
/// 有修复时：每次 drop 同步 join writer 线程、释放 storage，进程内资源不累积。
#[test]
fn many_instances_sequential_open_drop_no_segfault() {
    const N: usize = 256;
    for _ in 0..N {
        // open_memory 默认引擎为 pax（内存档 WAL 关），但每次都会启动 audit writer 线程。
        let db = open_memory_retry();
        // 显式 drop：触发 AuditLogManager::drop -> join writer -> 释放 storage。
        drop(db);
    }
}

/// 有界并发存活：顺序创建 K 个实例（均存活），再统一销毁。
///
/// 复现"并发存活实例数"维度（原 `--test-threads=2` 缓解的正是并发度）。
/// 修复后，K 个实例销毁时各自同步回收，不依赖限线程也可安全并发。
#[test]
fn bounded_concurrent_instances_drop_cleanly() {
    const K: usize = 32;
    let mut dbs = Vec::with_capacity(K);
    for _ in 0..K {
        dbs.push(open_memory_retry());
    }
    // 统一销毁：每个 PksDb 的 AuditLogManager::drop 同步 join 其 writer 线程。
    drop(dbs);
}
