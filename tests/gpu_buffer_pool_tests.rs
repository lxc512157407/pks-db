//! GPU Buffer 池化算法集成测试
//!
//! 迁移自 `src/storage/gpu/buffer_pool.rs` 内嵌测试（铁律 16：测试代码与正式代码分离）。
//! 覆盖 VMA 式分级 buffer 池的复用/分配/容量边界行为。

use pks_db::storage::gpu::buffer_pool::{BufferPoolCore, BufferSizeClass};

/// acquire 同 size 二次应命中池（reuse_count=1）
#[test]
fn buffer_pool_reuses_on_second_acquire() {
    let mut pool = BufferPoolCore::new();
    let buf = pool.acquire(1024); // Tiny
    pool.release(buf);
    let _buf2 = pool.acquire(1024); // 应命中
    assert_eq!(pool.stats().alloc_count, 1, "首次应分配");
    assert_eq!(pool.stats().reuse_count, 1, "二次应复用");
}

/// 不同字节数应分到正确的 size class
#[test]
fn buffer_pool_classifies_sizes_correctly() {
    assert_eq!(BufferSizeClass::classify(512), BufferSizeClass::Tiny);
    assert_eq!(BufferSizeClass::classify(1024), BufferSizeClass::Tiny);
    assert_eq!(BufferSizeClass::classify(1025), BufferSizeClass::Small);
    assert_eq!(BufferSizeClass::classify(65536), BufferSizeClass::Small);
    assert_eq!(BufferSizeClass::classify(65537), BufferSizeClass::Medium);
    assert_eq!(
        BufferSizeClass::classify(1_048_576),
        BufferSizeClass::Medium
    );
    assert_eq!(BufferSizeClass::classify(16_777_217), BufferSizeClass::Huge);
}

/// 不同 class 不互相干扰（Tiny 释放后 Small 不能复用）
#[test]
fn buffer_pool_classes_are_independent() {
    let mut pool = BufferPoolCore::new();
    let tiny = pool.acquire(512); // Tiny
    pool.release(tiny);
    let small = pool.acquire(65536); // Small
    assert_eq!(pool.stats().alloc_count, 2, "不同 class 各自分配");
    assert_eq!(pool.stats().reuse_count, 0, "Small 无可复用 Tiny");
    pool.release(small);
}

/// 超过 max_per_class 时丢弃多余 buffer（防内存膨胀）
#[test]
fn buffer_pool_drops_excess_on_overflow() {
    let mut pool = BufferPoolCore::with_capacity(2);
    let b1 = pool.acquire(1024);
    let b2 = pool.acquire(1024);
    let b3 = pool.acquire(1024);
    // 归还 3 个但 max=2，第 3 个应被丢弃
    pool.release(b1);
    pool.release(b2);
    pool.release(b3);
    let pool_ref = pool.free_pool.get(&BufferSizeClass::Tiny).unwrap();
    assert_eq!(pool_ref.len(), 2, "不应超过 max_per_class");
}

/// 命中率计算正确（reuse / (alloc + reuse)）
#[test]
fn buffer_pool_calculates_hit_rate() {
    let mut pool = BufferPoolCore::new();
    assert_eq!(pool.stats().hit_rate(), 0.0);
    let buf = pool.acquire(1024);
    pool.release(buf);
    let _buf2 = pool.acquire(1024); // reuse=1, alloc=1
    assert_eq!(pool.stats().hit_rate(), 0.5);
}

/// clear 清空空闲池（释放所有缓存 buffer）
#[test]
fn buffer_pool_clear_empties_free_pool() {
    let mut pool = BufferPoolCore::new();
    let buf = pool.acquire(1024);
    pool.release(buf);
    assert!(!pool.free_pool.is_empty());
    pool.clear();
    assert!(pool.free_pool.is_empty());
}

/// 每个 PooledBuffer 分配到唯一 id（单调递增）
#[test]
fn buffer_pool_assigns_unique_ids() {
    let mut pool = BufferPoolCore::new();
    let b1 = pool.acquire(1024);
    let b2 = pool.acquire(1024);
    assert_ne!(b1.id, b2.id, "每个 buffer id 应唯一");
}
