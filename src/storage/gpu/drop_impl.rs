/// GpuContext Drop 实现 — GPU 资源释放
///
/// 当 GpuContext 被丢弃时，按序释放所有 Vulkan 资源
use super::types::GpuContext;

#[cfg(feature = "gpu")]
impl Drop for GpuContext {
    fn drop(&mut self) {
        unsafe {
            let _ = self.device.device_wait_idle();
            self.destroy_gpu_resources();
        }
    }
}

#[cfg(feature = "gpu")]
impl GpuContext {
    /// 释放所有 GPU 资源（按依赖反序销毁）
    pub(crate) fn destroy_gpu_resources(&mut self) {
        unsafe {
            self.destroy_sm3_resources();
            self.destroy_sm9_resources();
            self.destroy_sm2_resources();
            self.destroy_base_resources();
            self.device.destroy_device(None);
            self.instance.destroy_instance(None);
        }
    }

    fn destroy_sm3_resources(&mut self) {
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
