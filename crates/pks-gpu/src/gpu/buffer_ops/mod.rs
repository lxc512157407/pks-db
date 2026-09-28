//! GPU 缓冲操作域（buffer_ops.rs 目录化 1:1 下沉）。

// =============================================================================
// SAFETY 注释
// =============================================================================
// GPU 内存操作使用 Vulkan ash 绑定调用。Vulkan 规范保证：
// - device 是通过 instance.enumerate_physical_devices 合法获取的有效句柄
// - 内存分配遵守 get_buffer_memory_requirements 返回的 memoryRequirements
// - 映射的内存指针在 device.wait_idle 后访问是安全的
// - 跨线程访问需要外部同步（此处仅在单线程上下文中使用）
// =============================================================================

/// GPU Buffer 管理与命令提交辅助方法
///
/// 提供 GpuContext 的 buffer 创建/上传/下载/销毁操作
/// 以及通用的 GPU 命令录制和提交辅助方法
use super::types::GpuContext;

#[cfg(feature = "gpu")]
use super::buffer_pool::PooledGpuBuffer;
#[cfg(feature = "gpu")]
use super::types::pooled_buffer_usage;
#[cfg(feature = "gpu")]
use ash::vk;
#[cfg(feature = "gpu")]
use ash::vk::Handle;

mod f32;
mod sync;
mod u32;

// 仅在 gpu feature 下编译：本模块测试依赖 ash::vk 与真 Vulkan 设备
// （此前只挂 #[cfg(test)]，导致 workspace --all-targets 在默认 feature 下 E0433）
#[cfg(all(test, feature = "gpu"))]
mod coverage_tests;
