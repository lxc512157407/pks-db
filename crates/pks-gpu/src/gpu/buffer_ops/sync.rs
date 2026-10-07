//! 提交同步面（自 buffer_ops.rs 1:1 下沉）：fence/submit/record_dispatch。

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
use crate::gpu::types::GpuContext;

#[cfg(feature = "gpu")]
use crate::gpu::buffer_pool::PooledGpuBuffer;
#[cfg(feature = "gpu")]
use crate::gpu::types::pooled_buffer_usage;
#[cfg(feature = "gpu")]
use ash::vk;
#[cfg(feature = "gpu")]
use ash::vk::Handle;

impl GpuContext {
    /// 超时返回 Err 让调用方回退，而非无限阻塞。
    pub(crate) fn wait_fence(&self) -> Result<(), String> {
        const FENCE_TIMEOUT_NS: u64 = 5_000_000_000; // 5s
        // SAFETY: self.fence 是本 ctx 拥有的合法 vk::Fence 句柄；wait_for_fences 仅阻塞等待信号，无内存写；超时返回 Err 交由调用方回退。
        unsafe {
            match self
                .device
                .wait_for_fences(&[self.fence], true, FENCE_TIMEOUT_NS)
            {
                Ok(()) => Ok(()),
                Err(vk::Result::TIMEOUT) => {
                    Err("GPU fence wait timed out (5s) — possible GPU hang/TDR".into())
                }
                Err(e) => Err(format!("Failed to wait fence: {}", e)),
            }
        }
    }

    /// 重置 fence + 提交命令 + 等待完成
    pub(crate) fn submit_and_wait(&self) -> Result<(), String> {
        const FENCE_TIMEOUT_NS: u64 = 5_000_000_000; // 5s
        // SAFETY: self.fence/self.cmd_buf/self.queue 均为本 ctx 拥有的合法 Vulkan 对象；reset_fences→queue_submit→wait_for_fences 顺序使用，cmd_buf 已正确录制，无并发访问。
        unsafe {
            self.device
                .reset_fences(&[self.fence])
                .map_err(|e| format!("Failed to reset fence: {}", e))?;
            let submit_info =
                vk::SubmitInfo::default().command_buffers(std::slice::from_ref(&self.cmd_buf));
            self.device
                .queue_submit(self.queue, &[submit_info], self.fence)
                .map_err(|e| format!("Failed to submit: {}", e))?;
            match self
                .device
                .wait_for_fences(&[self.fence], true, FENCE_TIMEOUT_NS)
            {
                Ok(()) => Ok(()),
                Err(vk::Result::TIMEOUT) => {
                    Err("GPU fence wait timed out (5s) — possible GPU hang/TDR".into())
                }
                Err(e) => Err(format!("Failed to wait fence: {}", e)),
            }
        }
    }

    /// 录制 compute dispatch 命令（含 memory barrier）
    pub(crate) fn record_dispatch(
        &self,
        pipeline: vk::Pipeline,
        pipeline_layout: vk::PipelineLayout,
        descriptor_sets: &[vk::DescriptorSet],
        push_data: &[u8],
        workgroup_count: u32,
    ) -> Result<(), String> {
        // SAFETY: self.cmd_buf 为本 ctx 拥有的合法 PRIMARY 命令缓冲区（未并发录制）；pipeline/descriptor_sets/push_data 均有效，push_data 字节数匹配 pipeline_layout 的 push constant 范围；录制顺序符合 Vulkan 命令缓冲规则。
        unsafe {
            self.device
                .reset_command_buffer(self.cmd_buf, vk::CommandBufferResetFlags::RELEASE_RESOURCES)
                .map_err(|e| format!("Failed to reset cmd buf: {}", e))?;
            let begin_info = vk::CommandBufferBeginInfo::default()
                .flags(vk::CommandBufferUsageFlags::ONE_TIME_SUBMIT);
            self.device
                .begin_command_buffer(self.cmd_buf, &begin_info)
                .map_err(|e| format!("Failed to begin command buffer: {}", e))?;
            self.device
                .cmd_bind_pipeline(self.cmd_buf, vk::PipelineBindPoint::COMPUTE, pipeline);
            self.device.cmd_bind_descriptor_sets(
                self.cmd_buf,
                vk::PipelineBindPoint::COMPUTE,
                pipeline_layout,
                0,
                descriptor_sets,
                &[],
            );
            self.device.cmd_push_constants(
                self.cmd_buf,
                pipeline_layout,
                vk::ShaderStageFlags::COMPUTE,
                0,
                push_data,
            );
            self.device
                .cmd_dispatch(self.cmd_buf, workgroup_count, 1, 1);
            let barrier = vk::MemoryBarrier::default()
                .src_access_mask(vk::AccessFlags::SHADER_WRITE)
                .dst_access_mask(vk::AccessFlags::TRANSFER_READ);
            self.device.cmd_pipeline_barrier(
                self.cmd_buf,
                vk::PipelineStageFlags::COMPUTE_SHADER,
                vk::PipelineStageFlags::TRANSFER,
                vk::DependencyFlags::empty(),
                &[barrier],
                &[],
                &[],
            );
            self.device
                .end_command_buffer(self.cmd_buf)
                .map_err(|e| format!("Failed to end command buffer: {}", e))
        }
    }
}
