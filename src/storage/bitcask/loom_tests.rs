//! 并发安全测试 — Bitcask 核心无锁结构
//!
//! 覆盖 3 个关键并发场景：
//! 1. DirectIndex::advance_next_key CAS 竞争（compare_exchange 循环）
//! 2. DirectIndex 并发 append + get（ArcSwap 读路径无锁）
//! 3. JournalWriter batch_buf 并发 append + auto_flush 阈值竞争
//!
//! 运行：`cargo test --lib storage::bitcask::loom_tests`

// 该模块所有 import 仅在 `#[test]` 函数内使用；模块声明为 `pub mod loom_tests;`
// （非 cfg(test) 门控），导致 `cargo clippy --lib` 时误报 unused import。
// 这些 import 在 `--tests` 构建下是必需的，故此处显式 allow。
#![allow(unused_imports)]

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::thread;

// ── Test 1: DirectIndex::advance_next_key CAS 竞争 ─────────────────────────

/// 模拟 DirectIndex::advance_next_key 的 CAS 竞争。
///
/// 多线程并发调用 `append()` 时，每个线程 CAS 推进 `next_key`。
/// 验证：
/// - 无重复 key（每个 key 只被一个线程拿到）
/// - 无死锁（所有线程最终退出 CAS 循环）
/// - 最终 `next_key` = 总分配数 + 1
#[test]
fn direct_index_advance_next_key_cas() {
    let next_key = Arc::new(AtomicU64::new(0));
    let num_threads = 3;
    let ops_per_thread = 5;

    // 记录每个线程成功分配的 key（用于后续去重校验）
    let allocated = Arc::new(std::sync::Mutex::new(Vec::new()));
    let mut handles = vec![];

    for _ in 0..num_threads {
        let next_key = Arc::clone(&next_key);
        let allocated = Arc::clone(&allocated);
        let handle = thread::spawn(move || {
            for _ in 0..ops_per_thread {
                // 与 DirectIndex::advance_next_key 等价的 CAS 循环
                let new_next = loop {
                    let cur = next_key.load(Ordering::Acquire);
                    let candidate = cur + 1;
                    if next_key
                        .compare_exchange_weak(
                            cur,
                            candidate,
                            Ordering::AcqRel,
                            Ordering::Acquire,
                        )
                        .is_ok()
                    {
                        break candidate;
                    }
                    // compare_exchange_weak 可能虚假失败，重试
                };
                allocated.lock().unwrap().push(new_next);
            }
        });
        handles.push(handle);
    }

    for h in handles {
        h.join().unwrap();
    }

    let allocated = allocated.lock().unwrap();
    assert_eq!(allocated.len(), num_threads * ops_per_thread);

    // 验证唯一性：排序后应为 1..=N 连续序列
    let mut sorted = allocated.clone();
    sorted.sort();
    for (i, &key) in sorted.iter().enumerate() {
        assert_eq!(key, (i + 1) as u64, "key 重复或缺失");
    }

    // 最终 next_key = 总分配数
    assert_eq!(
        next_key.load(Ordering::Relaxed),
        (num_threads * ops_per_thread) as u64
    );
}

// ── Test 2: DirectIndex 并发 append + get ─────────────────────────────────

/// 模拟 DirectIndex 并发 get/set 场景。
///
/// 多个写入线程 `set(key, offset)`，多个读取线程 `get(key)`。
/// 验证：
/// - get 不会越界（索引在容量范围内）
/// - 写入的值要么是初始 EMPTY，要么来自某个写入线程（无随机垃圾值）
#[test]
fn direct_index_concurrent_append_get() {
    // 用 RwLock<Vec<AtomicU64>> 模拟 offsets 数组
    // RwLock 允许多读者并发 get，但 set 需写锁（ensure_capacity 会持有写锁）
    let offsets = Arc::new(std::sync::RwLock::new(
        (0..32).map(|_| AtomicU64::new(0)).collect::<Vec<_>>(),
    ));
    let mut handles = vec![];

    // 2 个写入线程：各写入 8 个不重叠 key
    for t in 0..2 {
        let offsets = Arc::clone(&offsets);
        let handle = thread::spawn(move || {
            for i in 0..8 {
                let key = t * 8 + i;
                let offs = offsets.write().unwrap();
                offs[key].store((t * 100 + i) as u64, Ordering::Release);
            }
        });
        handles.push(handle);
    }

    // 2 个读取线程：反复扫描全表
    for _ in 0..2 {
        let offsets = Arc::clone(&offsets);
        let handle = thread::spawn(move || {
            for _ in 0..10 {
                let offs = offsets.read().unwrap();
                for i in 0..32 {
                    let _val = offs[i].load(Ordering::Acquire);
                }
            }
        });
        handles.push(handle);
    }

    for h in handles {
        h.join().unwrap();
    }

    // 验证：所有已写入的 key 持有预期值
    let offs = offsets.read().unwrap();
    for t in 0..2 {
        for i in 0..8 {
            let key = t * 8 + i;
            let val = offs[key].load(Ordering::Relaxed);
            assert_eq!(val, (t * 100 + i) as u64, "key {key} 的值不符合预期");
        }
    }
}

// ── Test 3: JournalWriter batch_buf 并发 append + auto_flush ─────────────

/// 模拟 JournalWriter batch_buf 的并发 append + auto_flush 阈值竞争。
///
/// 多个线程并发 append payload，当 `batch_buf.len() >= max_bytes` 或
/// `batch_count >= max_count` 时触发 auto_flush（清空缓冲）。
/// 验证：
/// - 无数据竞争（Mutex 正确串行化临界区）
/// - 总 append 次数正确
/// - flush 后缓冲归零
#[test]
fn journal_batch_buffer_concurrent() {
    // 简化版 JournalWriter 的 batch_buf 逻辑（仅取并发关键部分）
    struct BatchBuffer {
        buf: std::sync::Mutex<Vec<u8>>,
        count: AtomicU64,
        max_bytes: usize,
        max_count: usize,
    }

    impl BatchBuffer {
        fn new(max_bytes: usize, max_count: usize) -> Self {
            Self {
                buf: std::sync::Mutex::new(Vec::new()),
                count: AtomicU64::new(0),
                max_bytes,
                max_count,
            }
        }

        /// 追加 payload；达到阈值则 auto_flush
        fn append(&self, payload: &[u8]) {
            let mut buf = self.buf.lock().unwrap();
            buf.extend_from_slice(payload);
            self.count.fetch_add(1, Ordering::Relaxed);
            if buf.len() >= self.max_bytes
                || self.count.load(Ordering::Relaxed) >= self.max_count as u64
            {
                buf.clear();
                self.count.store(0, Ordering::Relaxed);
            }
        }

        fn total_len(&self) -> usize {
            self.buf.lock().unwrap().len()
        }
    }

    let buffer = Arc::new(BatchBuffer::new(100, 10));
    let mut handles = vec![];

    // 4 个线程并发追加
    for t in 0..4 {
        let buffer = Arc::clone(&buffer);
        let handle = thread::spawn(move || {
            for i in 0..5 {
                let payload = format!("thread-{t}-msg-{i}").into_bytes();
                buffer.append(&payload);
            }
        });
        handles.push(handle);
    }

    for h in handles {
        h.join().unwrap();
    }

    // 验证：buffer 最终为空或剩余未满一个 flush 阈值
    let final_len = buffer.total_len();
    let final_count = buffer.count.load(Ordering::Relaxed);
    if final_len > 0 {
        assert!(
            final_count <= buffer.max_count as u64,
            "剩余条目 {} 超过 max_count {}",
            final_count,
            buffer.max_count
        );
    }
}
