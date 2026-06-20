//! GPU Fence 同步
//!
//! 成熟度: [Stub] — 接口定义完成，GPU 实现待 Plan 8 Phase 1
//!
//! 当前问题：distance_gpu.rs 使用 vkQueueSubmit + vkQueueWaitIdle，
//! 所有 GPU 操作串行执行，无并发。
//!
//! 目标：使用 Vulkan Timeline Semaphore 或 Fence 实现异步回调，
//! 允许多个 compute pipeline 并发执行（如 batch_distance 与 batch_topk 并行）。
//!
//! 参考 Vulkan 1.2 Timeline Semaphore 规范。

#[cfg(feature = "gpu")]
use ash::vk;

/// Fence 同步状态
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FenceState {
    /// Fence 未触发（对应 GPU 操作未完成）
    Unsigned,
    /// Fence 已触发（对应 GPU 操作完成）
    Signed,
}

/// GPU 计算完成回调类型
#[cfg(feature = "gpu")]
pub type CompletionCallback = Box<dyn FnOnce(Result<(), String>) + Send + 'static>;

/// Fence 同步管理器
///
/// TODO (Plan 8 Phase 1):
/// 1. 替换 vkQueueWaitIdle 为 Timeline Semaphore
/// 2. 支持异步回调（Rust future / tokio 通知）
/// 3. 支持多 compute pipeline 并发（batch_distance + batch_topk 并行）
#[cfg(feature = "gpu")]
pub struct FenceSync {
    /// 活跃 fence 列表
    #[allow(dead_code)]
    pending: Vec<PendingOp>,
}

#[cfg(feature = "gpu")]
struct PendingOp {
    /// Vulkan fence handle
    #[allow(dead_code)]
    fence: vk::Fence,
    /// 完成回调（GPU 端完成后调用）
    #[allow(dead_code)]
    callback: Option<CompletionCallback>,
}

#[cfg(feature = "gpu")]
impl FenceSync {
    /// 创建 fence 同步管理器
    pub fn new() -> Self {
        Self {
            pending: Vec::new(),
        }
    }

    /// 提交 GPU 操作并关联 fence
    #[allow(dead_code)]
    pub fn submit_with_callback(
        &mut self,
        _queue: vk::Queue,
        _cmd_buf: vk::CommandBuffer,
        _callback: CompletionCallback,
    ) -> Result<(), String> {
        // Phase 1 Stub
        Err("GPU Fence 同步尚未实现".into())
    }

    /// 等待所有 pending 操作完成
    #[allow(dead_code)]
    pub fn wait_all(&mut self) -> Result<(), String> {
        // Phase 1 Stub: 当前使用 vkQueueWaitIdle 全局等待
        Ok(())
    }
}

// 非 GPU feature 下提供空实现占位
#[cfg(not(feature = "gpu"))]
pub struct FenceSync;

#[cfg(not(feature = "gpu"))]
impl FenceSync {
    #[allow(dead_code)]
    pub fn wait_all(&mut self) -> Result<(), String> {
        Ok(())
    }
}

impl Default for FenceSync {
    fn default() -> Self {
        #[cfg(feature = "gpu")]
        { FenceSync::new() }
        #[cfg(not(feature = "gpu"))]
        { FenceSync }
    }
}
