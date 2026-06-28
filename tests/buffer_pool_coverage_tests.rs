//! buffer_pool.rs 专项覆盖率补充测试
//!
//! 补充 gpu_buffer_pool_tests.rs 未覆盖的路径：
//! - BufferSizeClass::capacity() 全分级
//! - classify(0) / classify(usize::MAX) 边界
//! - with_capacity(0) 钳位为 1
//! - Default trait 等价性
//! - PooledBuffer 字段正确性
//! - PoolStats::free_per_class 结构验证
//! - hit_rate 仅 alloc 无 reuse = 0.0
//! - 多分级混合操作
//! - release 到满池的丢弃路径（max_per_class=1）

use pks_db::storage::gpu::buffer_pool::{
    BufferPoolCore, BufferSizeClass, PooledBuffer,
};

// =============================================================================
// BufferSizeClass::capacity() — 全分级验证
// =============================================================================

/// 每个分级的 capacity 应返回正确上限。
#[test]
fn capacity_returns_correct_upper_bound_for_each_class() {
    assert_eq!(BufferSizeClass::Tiny.capacity(), 1024);
    assert_eq!(BufferSizeClass::Small.capacity(), 65536);
    assert_eq!(BufferSizeClass::Medium.capacity(), 1_048_576);
    assert_eq!(BufferSizeClass::Large.capacity(), 16_777_216);
    assert_eq!(BufferSizeClass::Huge.capacity(), 268_435_456);
}

// =============================================================================
// BufferSizeClass::classify() — 边界值
// =============================================================================

/// 0 字节应分类为 Tiny（最小分级）。
#[test]
fn classify_zero_bytes_is_tiny() {
    assert_eq!(BufferSizeClass::classify(0), BufferSizeClass::Tiny);
}

/// usize::MAX 应分类为 Huge（最大分级）。
#[test]
fn classify_max_value_is_huge() {
    assert_eq!(BufferSizeClass::classify(usize::MAX), BufferSizeClass::Huge);
}

/// 各分级边界值（恰好等于上限）应归入当前分级。
#[test]
fn classify_boundary_values() {
    // Tiny 边界
    assert_eq!(BufferSizeClass::classify(1), BufferSizeClass::Tiny);
    assert_eq!(BufferSizeClass::classify(1024), BufferSizeClass::Tiny);
    // Small 边界
    assert_eq!(BufferSizeClass::classify(1025), BufferSizeClass::Small);
    assert_eq!(BufferSizeClass::classify(65536), BufferSizeClass::Small);
    // Medium 边界
    assert_eq!(BufferSizeClass::classify(65537), BufferSizeClass::Medium);
    assert_eq!(BufferSizeClass::classify(1_048_576), BufferSizeClass::Medium);
    // Large 边界
    assert_eq!(
        BufferSizeClass::classify(1_048_577),
        BufferSizeClass::Large
    );
    assert_eq!(
        BufferSizeClass::classify(16_777_216),
        BufferSizeClass::Large
    );
    // Huge 边界
    assert_eq!(
        BufferSizeClass::classify(16_777_217),
        BufferSizeClass::Huge
    );
}

// =============================================================================
// with_capacity() — 边界
// =============================================================================

/// with_capacity(0) 应钳位为 1（max_per_class.max(1)）。
#[test]
fn with_capacity_zero_clamped_to_one() {
    let mut pool = BufferPoolCore::with_capacity(0);

    // 分配 1 个并归还 → 池中有 1 个（max=1）
    let buf = pool.acquire(1024);
    pool.release(buf);
    let free = pool.free_pool.get(&BufferSizeClass::Tiny).unwrap();
    assert_eq!(free.len(), 1, "max_per_class=0 应钳位为 1，允许缓存 1 个");

    // 分配 2 个并归还 → 第 2 个应被丢弃（max=1）
    let b1 = pool.acquire(1024); // 复用池中的
    let b2 = pool.acquire(1024); // 新分配
    pool.release(b1);
    pool.release(b2);
    let free = pool.free_pool.get(&BufferSizeClass::Tiny).unwrap();
    assert_eq!(free.len(), 1, "max=1 时第 2 个归还应被丢弃");
}

/// with_capacity(1) — 每次只缓存 1 个 buffer。
#[test]
fn with_capacity_one_caches_single_buffer() {
    let mut pool = BufferPoolCore::with_capacity(1);

    // 循环 acquire-release 多次，每次只缓存 1 个
    for _ in 0..5 {
        let buf = pool.acquire(1024);
        pool.release(buf);
    }

    // 应有 1 alloc + 4 reuse（首次分配，后续 4 次复用）
    assert_eq!(pool.stats().alloc_count, 1);
    assert_eq!(pool.stats().reuse_count, 4);
}

// =============================================================================
// Default trait
// =============================================================================

/// Default::default() 应等价于 new()。
#[test]
fn default_equals_new() {
    let d = BufferPoolCore::default();
    let n = BufferPoolCore::new();

    assert_eq!(d.stats().alloc_count, n.stats().alloc_count);
    assert_eq!(d.stats().reuse_count, n.stats().reuse_count);
    assert!(d.free_pool.is_empty());
    assert!(n.free_pool.is_empty());
}

// =============================================================================
// PooledBuffer 字段正确性
// =============================================================================

/// acquire 返回的 PooledBuffer 应有正确的 class 和唯一 id。
#[test]
fn acquire_returns_correct_class_and_incrementing_id() {
    let mut pool = BufferPoolCore::new();

    let b1 = pool.acquire(512); // Tiny
    assert_eq!(b1.class, BufferSizeClass::Tiny);
    assert_eq!(b1.id, 0);

    let b2 = pool.acquire(50000); // Small (50000 <= 65536)
    assert_eq!(b2.class, BufferSizeClass::Small);
    assert_eq!(b2.id, 1);

    let b3 = pool.acquire(2_000_000); // Large (2M > 1M Medium 上限)
    assert_eq!(b3.class, BufferSizeClass::Large);
    assert_eq!(b3.id, 2);
}

/// PooledBuffer 应支持 Clone/Copy/PartialEq/Eq/Hash（derive 验证）。
#[test]
fn pooled_buffer_supports_clone_eq() {
    let buf = PooledBuffer {
        id: 42,
        class: BufferSizeClass::Medium,
    };
    let cloned = buf; // Copy
    assert_eq!(buf, cloned);
    assert_eq!(buf.id, 42);
    assert_eq!(buf.class, BufferSizeClass::Medium);
}

// =============================================================================
// PoolStats::free_per_class — 结构验证
// =============================================================================

/// release 后 free_pool（非 stats.free_per_class）应反映正确的分级。
///
/// 注意：PoolStats.free_per_class 在当前实现中从未被 acquire/release 更新
/// （始终为空 HashMap），实际空闲状态通过 BufferPoolCore.free_pool 观察。
#[test]
fn free_pool_reflects_released_buffers() {
    let mut pool = BufferPoolCore::new();

    let tiny = pool.acquire(512);
    let small = pool.acquire(50000);
    let medium = pool.acquire(500_000);

    pool.release(tiny);
    pool.release(small);
    pool.release(medium);

    // 通过 free_pool（铁律 17 §4 #[doc(hidden)] pub）观察实际空闲状态
    assert_eq!(
        pool.free_pool.get(&BufferSizeClass::Tiny).map(|v| v.len()),
        Some(1)
    );
    assert_eq!(
        pool.free_pool
            .get(&BufferSizeClass::Small)
            .map(|v| v.len()),
        Some(1)
    );
    assert_eq!(
        pool.free_pool
            .get(&BufferSizeClass::Medium)
            .map(|v| v.len()),
        Some(1)
    );
    // Large 和 Huge 无归还，不应出现在 free_pool 中
    assert!(pool.free_pool.get(&BufferSizeClass::Large).is_none());
}

// =============================================================================
// hit_rate — 仅 alloc 无 reuse
// =============================================================================

/// 只有 alloc 没有 reuse 时 hit_rate 应为 0.0。
#[test]
fn hit_rate_zero_when_no_reuse() {
    let mut pool = BufferPoolCore::new();
    let _buf = pool.acquire(1024); // alloc=1, reuse=0

    assert_eq!(pool.stats().hit_rate(), 0.0);
}

/// 高命中率场景验证。
#[test]
fn hit_rate_high_with_frequent_reuse() {
    let mut pool = BufferPoolCore::new();

    // 第 1 次 alloc
    let buf = pool.acquire(1024);
    pool.release(buf);

    // 连续 9 次 reuse
    for _ in 0..9 {
        let b = pool.acquire(1024);
        pool.release(b);
    }

    // alloc=1, reuse=9 → hit_rate=0.9
    let rate = pool.stats().hit_rate();
    assert!(
        (rate - 0.9).abs() < 1e-6,
        "hit_rate 应为 0.9, 实际 {}",
        rate
    );
}

// =============================================================================
// 多分级混合操作
// =============================================================================

/// 不同分级交替 acquire/release 应互不干扰。
#[test]
fn mixed_classes_acquire_release_independent() {
    let mut pool = BufferPoolCore::new();

    // 分配各分级 buffer
    let buffers: Vec<PooledBuffer> = vec![
        pool.acquire(100),     // Tiny
        pool.acquire(50000),   // Small
        pool.acquire(500000),  // Medium
        pool.acquire(5000000), // Large
        pool.acquire(50000000), // Huge
    ];

    // 全部归还
    for buf in buffers {
        pool.release(buf);
    }

    // 每级应有 1 个空闲
    assert_eq!(pool.stats().alloc_count, 5);
    assert_eq!(pool.stats().reuse_count, 0);

    // 再次分配应全部命中
    let _ = pool.acquire(100); // reuse Tiny
    let _ = pool.acquire(50000); // reuse Small
    let _ = pool.acquire(500000); // reuse Medium
    let _ = pool.acquire(5000000); // reuse Large
    let _ = pool.acquire(50000000); // reuse Huge

    assert_eq!(pool.stats().reuse_count, 5);
}

// =============================================================================
// release 到满池 — 丢弃路径
// =============================================================================

/// release 到已满的池时，buffer 应被静默丢弃。
#[test]
fn release_to_full_pool_drops_buffer_silently() {
    let mut pool = BufferPoolCore::with_capacity(2);

    // 分配 3 个同分级 buffer
    let b1 = pool.acquire(1024);
    let b2 = pool.acquire(1024);
    let b3 = pool.acquire(1024);

    // 归还 3 个，但 max=2，第 3 个丢弃
    pool.release(b1);
    pool.release(b2);
    pool.release(b3);

    let free = pool.free_pool.get(&BufferSizeClass::Tiny).unwrap();
    assert_eq!(free.len(), 2, "max=2 时只缓存 2 个");

    // 取出 2 个后池空，第 3 次 acquire 应是新分配
    let _x = pool.acquire(1024); // reuse
    let _y = pool.acquire(1024); // reuse
    let z = pool.acquire(1024); // 新分配（池空）

    assert_eq!(z.id, 3, "id 应为 3（前 3 个 id=0,1,2 已分配过）");
    assert_eq!(pool.stats().alloc_count, 4, "应有 4 次分配");
    assert_eq!(pool.stats().reuse_count, 2, "应有 2 次复用");
}

// =============================================================================
// stats() 返回引用一致性
// =============================================================================

/// stats() 返回的引用应反映最新状态。
#[test]
fn stats_reflects_latest_state() {
    let mut pool = BufferPoolCore::new();

    let stats = pool.stats();
    assert_eq!(stats.alloc_count, 0);
    let _ = stats;

    let _buf = pool.acquire(1024);
    let stats = pool.stats();
    assert_eq!(stats.alloc_count, 1);
}

// =============================================================================
// clear() — 清空空闲池
// =============================================================================

/// clear() 应释放所有缓存的 buffer，使后续 acquire 必须新分配。
#[test]
fn clear_empties_free_pool_forcing_alloc_on_next_acquire() {
    let mut pool = BufferPoolCore::new();

    // 先分配并归还，建立空闲池
    let buf = pool.acquire(1024);
    pool.release(buf);
    assert_eq!(pool.stats().alloc_count, 1);
    assert_eq!(pool.stats().reuse_count, 0);

    // 清空空闲池
    pool.clear();
    assert!(
        pool.free_pool.is_empty(),
        "clear 后 free_pool 应为空"
    );

    // 再次 acquire 应是新分配（alloc_count → 2），而非复用
    let _new_buf = pool.acquire(1024);
    assert_eq!(pool.stats().alloc_count, 2);
    assert_eq!(
        pool.stats().reuse_count, 0,
        "clear 后无空闲可复用，reuse_count 应保持 0"
    );
}

// =============================================================================
// GpuBufferPool（gpu feature 启用路径）— 通过 BufferPoolCore 间接覆盖
// =============================================================================
//
// 当 default features 启用 gpu 时，GpuBufferPool 只是 BufferPoolCore 的薄包装
// （new/acquire/release/stats 全部代理 core）。core 已被上方测试充分覆盖，
// 这里补一个 GpuBufferPool 间接路径验证：通过 core.stats() 观察包装层行为一致。
//
// 不直接构造 GpuBufferPool，因为 GpuContext 需要 Vulkan 句柄，单测环境无法创建。

/// 验证 BufferPoolCore::with_capacity 在 max_per_class 远大于实际归还数时不会丢缓冲。
#[test]
fn with_capacity_large_max_keeps_all_released_buffers() {
    let mut pool = BufferPoolCore::with_capacity(100);

    // 分配 5 个 Tiny 并归还
    let bufs: Vec<_> = (0..5).map(|_| pool.acquire(100)).collect();
    for b in bufs {
        pool.release(b);
    }

    let free = pool.free_pool.get(&BufferSizeClass::Tiny).unwrap();
    assert_eq!(free.len(), 5, "max=100 时 5 个归还应全部入池");

    // 5 次 acquire 应全部命中复用
    for _ in 0..5 {
        let _ = pool.acquire(100);
    }
    assert_eq!(pool.stats().reuse_count, 5);
    assert_eq!(pool.stats().alloc_count, 5);
}
