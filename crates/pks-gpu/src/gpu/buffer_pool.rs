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

// ============================================================================
// plan41 §11.24：池化操作序列属性测试（追加于文件尾，不触碰既有行）
//
// 镜像模型对照：随机 acquire/release/drain 操作序列下，池行为必须与
// HashMap 镜像模型逐步一致。属性面：
// 1. release 成功 ⟺ 该 size 链表未满（容量守恒 MAX_POOL_PER_SIZE）
// 2. try_acquire 命中 ⟺ 镜像模型同 size 非空（FIFO/LIFO 之外的唯一约束：
//    取出的 handle 必须是此前 release 进该 size 池的——size 隔离不串池）
// 3. drain_all 排空守恒：返回总数 == 池内余量，且池清空
// ============================================================================
#[cfg(all(test, feature = "gpu"))]
mod pool_proptests {
    use super::*;
    use ash::vk::Handle;
    use proptest::prelude::*;
    use std::collections::HashMap as StdHashMap;

    fn fake_entry(n: u64) -> PooledGpuBuffer {
        PooledGpuBuffer {
            buffer: ash::vk::Buffer::from_raw(n),
            memory: ash::vk::DeviceMemory::from_raw(n + 1000),
        }
    }

    /// 操作序列：Release(size, handle) / Acquire(size) / Drain
    #[derive(Debug, Clone)]
    enum Op {
        Release(u64, u64),
        Acquire(u64),
        Drain,
    }

    fn any_ops() -> impl Strategy<Value = Vec<Op>> {
        proptest::collection::vec(
            (0u8..3, 0u64..4, 0u64..8).prop_map(|(kind, size, handle)| match kind {
                0 => Op::Release(64 * (size + 1), handle),
                1 => Op::Acquire(64 * (size + 1)),
                _ => Op::Drain,
            }),
            0..60,
        )
    }

    proptest! {
        /// 属性 1+2+3：随机操作序列 vs 镜像模型逐步一致
        #[test]
        fn prop_pool_matches_mirror_model(ops in any_ops()) {
            let pool = VulkanBufferPool::new();
            // 镜像模型：size -> 空闲 handle 集合（容量上限同池）
            let mut mirror: StdHashMap<u64, Vec<u64>> = StdHashMap::new();
            let mut next_handle = 1000u64;

            for op in &ops {
                match op {
                    Op::Release(size, _) => {
                        // 每次 release 用全新 handle（模型只关心计数与归属）
                        let h = next_handle;
                        next_handle += 1;
                        let accepted = pool.release(*size, fake_entry(h));
                        let list = mirror.entry(*size).or_default();
                        let expected = list.len() < MAX_POOL_PER_SIZE;
                        if expected {
                            list.push(h);
                        }
                        prop_assert_eq!(accepted, expected,
                            "release acceptance must match mirror capacity check");
                    }
                    Op::Acquire(size) => {
                        let got = pool.try_acquire(*size);
                        let mirror_pop = mirror.get_mut(size).and_then(|l| l.pop());
                        match (got, mirror_pop) {
                            (Some(buf), Some(h)) => {
                                prop_assert_eq!(buf.buffer.as_raw(), h,
                                    "acquired handle must be one released into this size");
                            }
                            (None, None) => {}
                            (Some(_), None) => panic!("pool hit but mirror empty"),
                            (None, Some(_)) => panic!("mirror hit but pool empty"),
                            (Some(buf), Some(h)) => panic!(
                                "pool/mirror handle mismatch: got={:?} mirror={}",
                                buf.buffer.as_raw(), h
                            ),
                        }
                    }
                    Op::Drain => {
                        let drained = pool.drain_all();
                        let mirror_total: usize = mirror.values().map(|l| l.len()).sum();
                        prop_assert_eq!(drained.len(), mirror_total, "drain must conserve");
                        let drained_set: std::collections::HashSet<_> =
                            drained.iter().map(|b| b.buffer.as_raw()).collect();
                        let mirror_set: std::collections::HashSet<_> =
                            mirror.values().flatten().copied().collect();
                        prop_assert_eq!(drained_set, mirror_set, "drain must return exactly pooled handles");
                        mirror.clear();
                    }
                }
            }
        }
    }
}
