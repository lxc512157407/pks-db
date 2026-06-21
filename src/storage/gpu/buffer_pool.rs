//! GPU Buffer 池化
//!
//! 成熟度: [Partial] — BufferPoolCore 池化算法已实现，GPU Vulkan 集成待启用
//!
//! 设计分层：
//! - `BufferPoolCore`：纯 Rust 池化算法，管理虚拟 buffer handle（不依赖 Vulkan）
//! - GPU 集成层在启用 gpu feature 后接入 GpuContext（后续步骤）
//!
//! 参考 Vulkan Memory Allocator (VMA) 的池化设计。

use std::collections::HashMap;

/// Buffer 大小分级（2^n，GB 级别上限）
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum BufferSizeClass {
    /// 1 KB
    Tiny,
    /// 64 KB
    Small,
    /// 1 MB
    Medium,
    /// 16 MB
    Large,
    /// 256 MB（上限）
    Huge,
}

impl BufferSizeClass {
    /// 根据请求字节数确定大小分级
    pub fn classify(bytes: usize) -> Self {
        match bytes {
            b if b <= 1024 => BufferSizeClass::Tiny,
            b if b <= 65536 => BufferSizeClass::Small,
            b if b <= 1_048_576 => BufferSizeClass::Medium,
            b if b <= 16_777_216 => BufferSizeClass::Large,
            _ => BufferSizeClass::Huge,
        }
    }

    /// 获取分级对应的容量（上限）
    pub fn capacity(&self) -> usize {
        match self {
            BufferSizeClass::Tiny => 1024,
            BufferSizeClass::Small => 65536,
            BufferSizeClass::Medium => 1_048_576,
            BufferSizeClass::Large => 16_777_216,
            BufferSizeClass::Huge => 268_435_456,
        }
    }
}

/// 虚拟 buffer handle（解耦 Vulkan，使池化算法可在无 GPU 下测试）
///
/// 真实 GPU 集成时，每个 PooledBuffer 对应一个 vk::Buffer + vk::DeviceMemory。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct PooledBuffer {
    /// 池内唯一 ID
    pub id: u64,
    /// 大小分级
    pub class: BufferSizeClass,
}

/// 池化统计
#[derive(Debug, Clone, Default)]
pub struct PoolStats {
    /// 总分配次数（含池未命中时的新分配）
    pub alloc_count: u64,
    /// 池命中复用次数
    pub reuse_count: u64,
    /// 当前空闲 buffer 数（按分级）
    pub free_per_class: HashMap<BufferSizeClass, usize>,
}

impl PoolStats {
    /// 命中率 = reuse / (alloc + reuse)
    pub fn hit_rate(&self) -> f64 {
        let total = self.alloc_count + self.reuse_count;
        if total == 0 {
            0.0
        } else {
            self.reuse_count as f64 / total as f64
        }
    }
}

/// Buffer 池化算法核心（纯 Rust，不依赖 Vulkan）
///
/// 管理按大小分级的虚拟 buffer 池：
/// - acquire(size)：优先从空闲池取（命中 reuse_count++），未命中则新分配（alloc_count++）
/// - release(buffer)：归还到空闲池，供下次复用
///
/// 这是 VMA 式分级的简化版，真实 GPU 集成时把 PooledBuffer 映射到 vk::Buffer。
pub struct BufferPoolCore {
    /// 每级最大缓存数量（防止内存泄漏）
    max_per_class: usize,
    /// 空闲池：class → 可用 buffer 列表
    free_pool: HashMap<BufferSizeClass, Vec<PooledBuffer>>,
    /// 下一个 buffer ID（单调递增）
    next_id: u64,
    /// 统计
    stats: PoolStats,
}

impl BufferPoolCore {
    /// 创建池（每级默认上限 8）
    pub fn new() -> Self {
        Self::with_capacity(8)
    }

    /// 创建池，指定每级最大缓存数量
    pub fn with_capacity(max_per_class: usize) -> Self {
        Self {
            max_per_class: max_per_class.max(1),
            free_pool: HashMap::new(),
            next_id: 0,
            stats: PoolStats::default(),
        }
    }

    /// 获取一个 buffer（优先从池中复用，未命中则新分配）
    ///
    /// 返回的 buffer 处于"已借出"状态，调用方用完后必须 release 归还。
    pub fn acquire(&mut self, size: usize) -> PooledBuffer {
        let class = BufferSizeClass::classify(size);
        let pool = self.free_pool.entry(class).or_default();
        if let Some(buf) = pool.pop() {
            self.stats.reuse_count += 1;
            buf
        } else {
            self.stats.alloc_count += 1;
            let id = self.next_id;
            self.next_id += 1;
            PooledBuffer { id, class }
        }
    }

    /// 归还 buffer 到空闲池（超过 max_per_class 则丢弃）
    pub fn release(&mut self, buf: PooledBuffer) {
        let pool = self.free_pool.entry(buf.class).or_default();
        if pool.len() < self.max_per_class {
            pool.push(buf);
        }
        // 超过上限则丢弃（防内存膨胀）
    }

    /// 获取统计快照
    pub fn stats(&self) -> &PoolStats {
        &self.stats
    }

    /// 清空空闲池（释放所有缓存 buffer）
    pub fn clear(&mut self) {
        self.free_pool.clear();
    }
}

impl Default for BufferPoolCore {
    fn default() -> Self {
        Self::new()
    }
}

// ============================================================================
// GPU 集成层（Vulkan feature 启用时可用）
// ============================================================================

#[cfg(feature = "gpu")]
use super::types::GpuContext;

/// GPU Buffer 池：按大小分级复用 Vulkan Buffer（GPU 集成层，待后续步骤接入真实 Vulkan 调用）
///
/// 成熟度：[Partial] — 算法层（BufferPoolCore）已实现，Vulkan 集成层待接入
#[cfg(feature = "gpu")]
pub struct GpuBufferPool {
    /// GPU 上下文
    #[allow(dead_code)]
    ctx: std::sync::Arc<GpuContext>,
    /// 池化算法核心
    core: BufferPoolCore,
}

#[cfg(feature = "gpu")]
impl GpuBufferPool {
    /// 创建 buffer 池
    pub fn new(ctx: std::sync::Arc<GpuContext>) -> Self {
        Self {
            ctx,
            core: BufferPoolCore::new(),
        }
    }

    /// 从池中获取一个 buffer handle（算法层复用）
    pub fn acquire(&mut self, size: usize) -> Result<PooledBuffer, String> {
        Ok(self.core.acquire(size))
    }

    /// 归还 buffer 到池中
    pub fn release(&mut self, buf: PooledBuffer) {
        self.core.release(buf);
    }

    /// 获取统计
    pub fn stats(&self) -> &PoolStats {
        self.core.stats()
    }
}

// 非 GPU feature 下提供空实现占位
#[cfg(not(feature = "gpu"))]
pub struct GpuBufferPool;

#[cfg(not(feature = "gpu"))]
impl GpuBufferPool {
    #[allow(dead_code)]
    pub fn new() -> Self {
        GpuBufferPool
    }
    #[allow(dead_code)]
    pub fn acquire(&mut self, _size: usize) -> Result<PooledBuffer, String> {
        Err("GPU feature 未启用".into())
    }
    #[allow(dead_code)]
    pub fn release(&mut self, _buf: PooledBuffer) {}
}

#[cfg(test)]
mod tests {
    use super::*;

    /// acquire 同 size 二次应命中池（reuse_count=1）
    #[test]
    fn test_acquire_reuse_on_second_call() {
        let mut pool = BufferPoolCore::new();
        let buf = pool.acquire(1024); // Tiny
        pool.release(buf);
        let _buf2 = pool.acquire(1024); // 应命中
        assert_eq!(pool.stats().alloc_count, 1, "首次应分配");
        assert_eq!(pool.stats().reuse_count, 1, "二次应复用");
    }

    /// 不同 size 分到不同 class
    #[test]
    fn test_classify_sizes() {
        assert_eq!(BufferSizeClass::classify(512), BufferSizeClass::Tiny);
        assert_eq!(BufferSizeClass::classify(1024), BufferSizeClass::Tiny);
        assert_eq!(BufferSizeClass::classify(1025), BufferSizeClass::Small);
        assert_eq!(BufferSizeClass::classify(65536), BufferSizeClass::Small);
        assert_eq!(BufferSizeClass::classify(65537), BufferSizeClass::Medium);
        assert_eq!(BufferSizeClass::classify(1_048_576), BufferSizeClass::Medium);
        assert_eq!(BufferSizeClass::classify(16_777_217), BufferSizeClass::Huge);
    }

    /// 不同 class 不互相干扰
    #[test]
    fn test_different_classes_independent() {
        let mut pool = BufferPoolCore::new();
        let tiny = pool.acquire(512); // Tiny
        pool.release(tiny);
        let small = pool.acquire(65536); // Small
        assert_eq!(pool.stats().alloc_count, 2, "不同 class 各自分配");
        assert_eq!(pool.stats().reuse_count, 0, "Small 无可复用 Tiny");
        pool.release(small);
    }

    /// 超过 max_per_class 时丢弃多余 buffer
    #[test]
    fn test_overflow_drops_excess() {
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

    /// 命中率计算正确
    #[test]
    fn test_hit_rate() {
        let mut pool = BufferPoolCore::new();
        assert_eq!(pool.stats().hit_rate(), 0.0);
        let buf = pool.acquire(1024);
        pool.release(buf);
        let _buf2 = pool.acquire(1024); // reuse=1, alloc=1
        assert_eq!(pool.stats().hit_rate(), 0.5);
    }

    /// clear 清空空闲池
    #[test]
    fn test_clear_empties_pool() {
        let mut pool = BufferPoolCore::new();
        let buf = pool.acquire(1024);
        pool.release(buf);
        assert!(!pool.free_pool.is_empty());
        pool.clear();
        assert!(pool.free_pool.is_empty());
    }

    /// 每个 PooledBuffer 有唯一 id
    #[test]
    fn test_unique_ids() {
        let mut pool = BufferPoolCore::new();
        let b1 = pool.acquire(1024);
        let b2 = pool.acquire(1024);
        assert_ne!(b1.id, b2.id, "每个 buffer id 应唯一");
    }
}
