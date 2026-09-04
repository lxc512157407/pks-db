//! GPU Buffer 池化（K5）
//!
//! 按精确请求字节数复用 `(vk::Buffer + vk::DeviceMemory)`，消除 distance / topk /
//! sm3 等高频 GPU 计算路径每次 `create_buffer`/`destroy_buffer` 的 Vulkan 分配开销。
//!
//! ## 为什么按"精确请求字节数"而非 size class 分桶
//! Vulkan 对同一请求大小在同一设备上返回的 `mem_reqs.size` 确定；按精确 size key
//! 复用可保证容量一致、安全。若按 size class（Tiny/Small/...）分桶，class 内不同
//! 请求的实际容量不同，小请求入池后被大请求复用会**越界**。早期 `BufferPoolCore`
//! 采用 class 分桶且不校验容量，对真实 Vulkan buffer 不安全，已移除。
//!
//! ## 设计分层
//! - `VulkanBufferPool`：纯 bookkeeping（`acquire`/`release`/`drain_all` 只动 HashMap），
//!   **不持有 device、不做任何 Vulkan 调用**——真分配/释放由 `GpuContext`（持有 device）
//!   在 `create_buffer`/`destroy_buffer` 中编排。这样池本身可脱离 GPU 单测。
//! - 自带 `parking_lot::Mutex`，`GpuContext` 只持有一个该类型字段。

#[cfg(feature = "gpu")]
use parking_lot::Mutex;
#[cfg(feature = "gpu")]
use std::collections::HashMap;

/// 每个请求大小的最大缓存条目数（防内存膨胀）
pub const MAX_POOL_PER_SIZE: usize = 8;

/// 池化的 GPU buffer 条目（vk::Buffer + 已 bind 的 HOST_VISIBLE memory）
#[cfg(feature = "gpu")]
#[derive(Clone, Copy)]
pub(crate) struct PooledGpuBuffer {
    pub(crate) buffer: ash::vk::Buffer,
    pub(crate) memory: ash::vk::DeviceMemory,
}

/// GPU buffer 池：精确 size key、自带锁、纯 bookkeeping
///
/// 命中语义：
/// - `try_acquire(size)`：从 size 对应的空闲链表 pop 一个；未命中返回 `None`。
/// - `release(size, entry)`：归还；若该 size 空闲链表已达 `MAX_POOL_PER_SIZE`，
///   返回 `false`，调用方应真销毁（free_memory + destroy_buffer）。
/// - `drain_all()`：Drop 时排空全部条目，返回给调用方逐个真释放。
#[cfg(feature = "gpu")]
pub(crate) struct VulkanBufferPool {
    inner: Mutex<HashMap<u64, Vec<PooledGpuBuffer>>>,
}

#[cfg(feature = "gpu")]
impl Default for VulkanBufferPool {
    fn default() -> Self {
        Self {
            inner: Mutex::new(HashMap::new()),
        }
    }
}

#[cfg(feature = "gpu")]
impl VulkanBufferPool {
    pub(crate) fn new() -> Self {
        Self::default()
    }

    /// 尝试取一个匹配 size 的池化 buffer；命中返回 entry，未命中 None
    pub(crate) fn try_acquire(&self, size_bytes: u64) -> Option<PooledGpuBuffer> {
        self.inner
            .lock()
            .get_mut(&size_bytes)
            .and_then(|list| list.pop())
    }

    /// 归还 entry 到 size 对应的空闲链表；链表满则返回 false（调用方应真销毁）
    pub(crate) fn release(&self, size_bytes: u64, entry: PooledGpuBuffer) -> bool {
        let mut inner = self.inner.lock();
        let list = inner.entry(size_bytes).or_default();
        if list.len() < MAX_POOL_PER_SIZE {
            list.push(entry);
            true
        } else {
            false
        }
    }

    /// Drop 时排空全部条目（调用方负责逐个 free_memory + destroy_buffer）
    pub(crate) fn drain_all(&self) -> Vec<PooledGpuBuffer> {
        let mut inner = self.inner.lock();
        let mut out = Vec::new();
        for list in inner.values_mut() {
            out.append(list);
        }
        out
    }
}

// 非 gpu feature 占位（保持类型存在，方法空实现）
#[cfg(not(feature = "gpu"))]
#[allow(dead_code)] // 占位类型：仅维持 GpuContext 字段类型面，无运行时消费
pub(crate) struct VulkanBufferPool;

#[cfg(not(feature = "gpu"))]
#[allow(dead_code)]
impl VulkanBufferPool {
    pub(crate) fn new() -> Self {
        VulkanBufferPool
    }
}

#[cfg(test)]
mod tests {
    //! 纯 bookkeeping 单测——用 from_raw 构造假 vk handle，无需真实 GPU。
    use super::*;
    #[cfg(feature = "gpu")]
    use ash::vk::Handle;

    #[cfg(feature = "gpu")]
    fn fake_entry(n: u64) -> PooledGpuBuffer {
        PooledGpuBuffer {
            buffer: ash::vk::Buffer::from_raw(n),
            memory: ash::vk::DeviceMemory::from_raw(n + 1000),
        }
    }

    #[cfg(feature = "gpu")]
    #[test]
    fn acquire_miss_returns_none() {
        let pool = VulkanBufferPool::new();
        assert!(pool.try_acquire(1024).is_none());
    }

    #[cfg(feature = "gpu")]
    #[test]
    fn release_then_acquire_reuses() {
        let pool = VulkanBufferPool::new();
        assert!(pool.release(1024, fake_entry(1)));
        let got = pool.try_acquire(1024).expect("应命中");
        assert_eq!(got.buffer.as_raw(), 1);
    }

    #[cfg(feature = "gpu")]
    #[test]
    fn sizes_are_independent() {
        let pool = VulkanBufferPool::new();
        assert!(pool.release(64, fake_entry(1)));
        assert!(pool.release(128, fake_entry(2)));
        // 取 64 不应命中 128 池
        let got = pool.try_acquire(64).expect("64 命中");
        assert_eq!(got.buffer.as_raw(), 1);
        assert!(pool.try_acquire(128).is_some()); // 128 仍在
        assert!(pool.try_acquire(64).is_none()); // 64 已被取走
    }

    #[cfg(feature = "gpu")]
    #[test]
    fn release_overflow_drops() {
        let pool = VulkanBufferPool::new();
        for i in 0..MAX_POOL_PER_SIZE {
            assert!(pool.release(256, fake_entry(i as u64)));
        }
        // 超过上限应返回 false（调用方需真销毁）
        assert!(!pool.release(256, fake_entry(99)));
    }

    #[cfg(feature = "gpu")]
    #[test]
    fn drain_all_empties_pool() {
        let pool = VulkanBufferPool::new();
        pool.release(64, fake_entry(1));
        pool.release(128, fake_entry(2));
        pool.release(64, fake_entry(3));
        let drained = pool.drain_all();
        assert_eq!(drained.len(), 3);
        assert!(pool.try_acquire(64).is_none());
        assert!(pool.try_acquire(128).is_none());
    }
}
