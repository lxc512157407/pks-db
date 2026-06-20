//! GPU Buffer 池化
//!
//! 成熟度: [Stub] — 接口定义完成，GPU 实现待 Plan 8 Phase 1
//!
//! 当前问题：每次 GPU 调用都分配新的 Vulkan Buffer + Device Memory，
//! 完成后立即释放，导致大量 vkAllocateMemory/vkFreeMemory 调用。
//!
//! 目标：维护预分配 buffer 池，按大小分级复用，消除运行时分配开销。
//!
//! 参考 Vulkan Memory Allocator (VMA) 的池化设计，
//! 但当前 stub 仅提供接口层，实际实现依赖 gpu feature。

use super::types::GpuContext;

#[cfg(feature = "gpu")]
use ash::vk;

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

/// GPU Buffer 池：按大小分级复用 Vulkan Buffer
///
/// TODO (Plan 8 Phase 1):
/// 1. 预分配固定数量 buffer（每个 size class 4-8 个）
/// 2. 请求时从池中取出，用完后归还
/// 3. 池枯竭时扩容（最多 2x），空闲时缩容
#[cfg(feature = "gpu")]
pub struct GpuBufferPool {
    /// GPU 上下文
    #[allow(dead_code)]
    ctx: std::sync::Arc<GpuContext>,
    /// 最大每级 buffer 数量
    #[allow(dead_code)]
    max_per_class: usize,
}

#[cfg(feature = "gpu")]
impl GpuBufferPool {
    /// 创建 buffer 池
    pub fn new(ctx: std::sync::Arc<GpuContext>) -> Self {
        Self {
            ctx,
            max_per_class: 8,
        }
    }

    /// 从池中获取指定大小的 buffer（当前为占位，每次调用都分配新 buffer）
    #[allow(dead_code)]
    pub fn acquire(&mut self, _size: usize) -> Result<(), String> {
        // Phase 1 Stub
        Err("GPU Buffer 池化尚未实现".into())
    }

    /// 归还 buffer 到池中
    #[allow(dead_code)]
    pub fn release(&mut self, _size: usize) {
        // Phase 1 Stub
    }
}

// 非 GPU feature 下提供空实现占位
#[cfg(not(feature = "gpu"))]
pub struct GpuBufferPool;

#[cfg(not(feature = "gpu"))]
impl GpuBufferPool {
    #[allow(dead_code)]
    pub fn acquire(&mut self, _size: usize) -> Result<(), String> {
        Err("GPU feature 未启用".into())
    }

    #[allow(dead_code)]
    pub fn release(&mut self, _size: usize) {}
}
