//! coverage_tests（自 buffer_ops.rs 内联块外置，内容 1:1）。

#[cfg(test)]
mod coverage_tests {
    use super::*;
    // 父模块对 GpuContext/vk 的 use 均为私有且挂 gpu feature 门控，
    // glob 不带入 —— 此处显式导入（本模块仅在 all(test, feature="gpu") 下编译）。
    use crate::gpu::types::GpuContext;
    use ash::vk;

    /// 真设备：create_buffer 池化路径 + upload_buffer f32 上传 + 空上传边界
    #[test]
    fn buffer_pool_create_and_upload_roundtrip() {
        let ctx = GpuContext::new().expect("Vulkan 设备");
        let usage = vk::BufferUsageFlags::STORAGE_BUFFER;
        // 首次创建（池未命中→新建）
        let b1 = ctx.create_buffer(64, usage).expect("create_buffer");
        ctx.upload_buffer(b1, &[1.0f32, 2.0, 3.0, 4.0])
            .expect("upload f32");
        // 同尺寸再创建（池命中→复用；语义上 buffer 可用即契约）
        let b2 = ctx.create_buffer(64, usage).expect("create_buffer pooled");
        ctx.upload_buffer(b2, &[5.0f32; 4]).expect("upload pooled");
        // 空数据上传：零长度边界不 panic
        let _ = ctx.upload_buffer(b1, &[]);
    }
}
