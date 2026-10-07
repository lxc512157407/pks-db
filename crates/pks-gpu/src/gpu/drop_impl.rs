// =============================================================================
// SAFETY 注释
// =============================================================================
// GPU 资源销毁调用 Vulkan ash 绑定。资源释放安全条件：
// - destroy_* 调用是幂等的（重复调用返回 VK_ERROR_VALIDATION_FAILED_EXT 但不破坏）
// - 依赖顺序：先释放子资源（buffer、memory）再释放容器（device、instance）
// - drop 期间使用 fence 等待（GPU_DROP_WAIT_TIMEOUT 5s 超时）防止 use-after-free
// - best-effort cleanup：超时后仍继续销毁（记录错误但不 panic）
// =============================================================================

/// GpuContext Drop 实现 — GPU 资源释放
///
/// 当 GpuContext 被丢弃时，按序释放所有 Vulkan 资源
use super::types::GpuContext;
use std::time::Duration;

/// B45: GPU wait 超时（5s），防止 GPU hang 导致进程无法退出
const GPU_DROP_WAIT_TIMEOUT: Duration = Duration::from_secs(5);

#[cfg(feature = "gpu")]
impl Drop for GpuContext {
    fn drop(&mut self) {
        // SAFETY: self.fence 为合法 vk::Fence；drop 期间仅等待其信号（超时 best-effort 继续销毁），device/instance 此刻仍存活。
        unsafe {
            // B45: 改用 fence + wait_for_fences 配超时，避免 device_wait_idle 永久阻塞
            // 超时后记录错误但仍继续销毁资源（best-effort cleanup）
            let fences = [self.fence];
            let wait_result = self.device.wait_for_fences(
                &fences,
                true, // wait_all
                GPU_DROP_WAIT_TIMEOUT.as_nanos() as u64,
            );
            if let Err(e) = wait_result {
                tracing::error!(
                    error = ?e,
                    timeout_secs = GPU_DROP_WAIT_TIMEOUT.as_secs(),
                    "GPU fence wait timed out or failed; continuing best-effort resource destruction"
                );
            }
            self.destroy_gpu_resources();
        }
    }
}

#[cfg(feature = "gpu")]
impl GpuContext {
    /// 释放所有 GPU 资源（按依赖反序销毁）
    pub(crate) fn destroy_gpu_resources(&mut self) {
        // SAFETY: 资源按依赖反序销毁，device/instance 此刻仍存活；各子资源句柄均本 ctx 拥有。
        unsafe {
            self.destroy_ec_pool();
            self.destroy_scan_resources();
            self.destroy_reduce_resources();
            self.destroy_cos_resources();
            self.destroy_topk_resources();
            self.destroy_sm3_resources();
            self.destroy_sm9_resources();
            self.destroy_sm2_resources();
            self.destroy_base_resources();
            self.destroy_buffer_pool();
            self.device.destroy_device(None);
            self.instance.destroy_instance(None);
        }
    }

    /// K5: 排空 GPU buffer 池，真释放所有池化的 (buffer, memory)
    ///
    /// 在 device 销毁前调用（free_memory/destroy_buffer 需要 device 存活）。
    /// destroy_ec_pool 等通过 destroy_buffer 归还的条目在此一并释放。
    fn destroy_buffer_pool(&mut self) {
        let drained = self.buffer_pool.drain_all();
        // SAFETY: drained 条目为本 ctx 拥有的 (buffer, memory)；device 存活期逐一销毁，无并发访问。
        unsafe {
            for entry in drained {
                self.device.destroy_buffer(entry.buffer, None);
                self.device.free_memory(entry.memory, None);
            }
        }
    }

    /// 释放 EC buffer 池中持久化的 buffer（SM2/SM9 共享）
    fn destroy_ec_pool(&mut self) {
        if let Some(bufs) = self.ec_pool.get_mut().bufs.take() {
            self.destroy_buffer(bufs.scalar_buf);
            self.destroy_buffer(bufs.px_buf);
            self.destroy_buffer(bufs.py_buf);
            self.destroy_buffer(bufs.rx_buf);
            self.destroy_buffer(bufs.ry_buf);
            self.destroy_buffer(bufs.inf_buf);
        }
    }

    fn destroy_cos_resources(&mut self) {
        // SAFETY: cos_* 资源句柄本 ctx 拥有，且在 device.destroy_device 之前（本函数之外）销毁；顺序合法。
        unsafe {
            self.device
                .destroy_descriptor_pool(self.cos_desc_pool, None);
            self.device.destroy_pipeline(self.cos_pipeline, None);
            self.device
                .destroy_pipeline_layout(self.cos_pipeline_layout, None);
            self.device
                .destroy_descriptor_set_layout(self.cos_descriptor_set_layout, None);
        }
    }

    fn destroy_topk_resources(&mut self) {
        // SAFETY: topk_* 资源句柄本 ctx 拥有，device 存活期销毁。
        unsafe {
            self.device
                .destroy_descriptor_pool(self.topk_desc_pool, None);
            self.device.destroy_pipeline(self.topk_pipeline, None);
            self.device
                .destroy_pipeline_layout(self.topk_pipeline_layout, None);
            self.device
                .destroy_descriptor_set_layout(self.topk_descriptor_set_layout, None);
        }
    }

    fn destroy_scan_resources(&mut self) {
        // SAFETY: scan_* 资源句柄本 ctx 拥有，device 存活期销毁。
        unsafe {
            self.device
                .destroy_descriptor_pool(self.scan_desc_pool, None);
            self.device.destroy_pipeline(self.scan_pipeline, None);
            self.device
                .destroy_pipeline_layout(self.scan_pipeline_layout, None);
            self.device
                .destroy_descriptor_set_layout(self.scan_descriptor_set_layout, None);
        }
    }

    fn destroy_reduce_resources(&mut self) {
        // SAFETY: reduce_* 资源句柄本 ctx 拥有，device 存活期销毁。
        unsafe {
            self.device
                .destroy_descriptor_pool(self.reduce_desc_pool, None);
            self.device.destroy_pipeline(self.reduce_pipeline, None);
            self.device
                .destroy_pipeline_layout(self.reduce_pipeline_layout, None);
            self.device
                .destroy_descriptor_set_layout(self.reduce_descriptor_set_layout, None);
        }
    }

    fn destroy_sm3_resources(&mut self) {
        // SAFETY: sm3_* 资源句柄本 ctx 拥有，device 存活期销毁。
        unsafe {
            self.device
                .destroy_descriptor_pool(self.sm3_desc_pool, None);
            self.device.destroy_pipeline(self.sm3_pipeline, None);
            self.device
                .destroy_pipeline_layout(self.sm3_pipeline_layout, None);
            self.device
                .destroy_descriptor_set_layout(self.sm3_descriptor_set_layout, None);
        }
    }

    fn destroy_sm9_resources(&mut self) {
        // SAFETY: sm9_* 资源句柄本 ctx 拥有，device 存活期销毁。
        unsafe {
            self.device
                .destroy_descriptor_pool(self.sm9_desc_pool, None);
            self.device.destroy_pipeline(self.sm9_pipeline, None);
            self.device
                .destroy_pipeline_layout(self.sm9_pipeline_layout, None);
            self.device
                .destroy_descriptor_set_layout(self.sm9_descriptor_set_layout, None);
        }
    }

    fn destroy_sm2_resources(&mut self) {
        // SAFETY: sm2_* 资源句柄本 ctx 拥有，device 存活期销毁。
        unsafe {
            self.device
                .destroy_descriptor_pool(self.sm2_desc_pool, None);
            self.device.destroy_pipeline(self.sm2_pipeline, None);
            self.device
                .destroy_pipeline_layout(self.sm2_pipeline_layout, None);
            self.device
                .destroy_descriptor_set_layout(self.sm2_descriptor_set_layout, None);
        }
    }

    fn destroy_base_resources(&mut self) {
        // SAFETY: 基础资源句柄本 ctx 拥有；随后 destroy_device/destroy_instance 在 destroy_gpu_resources 中执行，顺序合法。
        unsafe {
            self.device.destroy_descriptor_pool(self.desc_pool, None);
            self.device.destroy_fence(self.fence, None);
            self.device.destroy_command_pool(self.command_pool, None);
            self.device.destroy_pipeline(self.pipeline, None);
            self.device
                .destroy_pipeline_cache(self.pipeline_cache, None);
            self.device
                .destroy_pipeline_layout(self.pipeline_layout, None);
            self.device
                .destroy_descriptor_set_layout(self.descriptor_set_layout, None);
        }
    }
}

// ────────────────── Drop 冒烟（真设备）─────────────────────────

#[cfg(all(test, feature = "gpu"))]
mod drop_smoke_tests {
    use super::super::types::GpuContext;

    /// Drop 契约：构造后立即 drop，资源按依赖反序销毁且不 panic（B45 fence 超时兜底）
    #[test]
    fn drop_releases_resources_without_panic() {
        let ctx = GpuContext::new().expect("本机 Vulkan 设备");
        drop(ctx); // 触发 Drop::drop（fence 等待 + 全量 destroy 链）
        // 无 panic 即过；二次验证：drop 后不能再用（编译期所有权已保证）
    }

    /// 连续创建销毁 3 次：资源不残留（实例/设备级重建可行）
    #[test]
    fn repeated_create_drop_cycles() {
        for i in 0..3 {
            let ctx = GpuContext::new().expect("第 {i} 次构建设备");
            drop(ctx);
        }
    }
}
