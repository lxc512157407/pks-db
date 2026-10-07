//! GPU Reduce — 聚合 SUM/MIN/MAX/COUNT 的 Vulkan Compute Shader 实现
//!
//! 对接 [shaders/reduce.comp](../../../shaders/reduce.comp)。
//! 两阶段 tree reduce：Phase 0 每 workgroup reduce 256 元素 → scratch，
//! Phase 1 最终 reduce scratch → result。

use super::types::GpuContext;

#[cfg(feature = "gpu")]
use ash::vk;

/// GPU reduce 操作类型（与 shader 常量对齐）
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum ReduceOp {
    Sum = 0,
    Min = 1,
    Max = 2,
    Count = 3,
}

/// GPU reduce 入口（带 CPU 回退）
pub fn batch_reduce_gpu_or_fallback(ctx: &GpuContext, data: &[f32], op: ReduceOp) -> f32 {
    if data.is_empty() {
        return match op {
            ReduceOp::Sum | ReduceOp::Count => 0.0,
            ReduceOp::Min | ReduceOp::Max => f32::NAN,
        };
    }
    #[cfg(feature = "gpu")]
    {
        ctx.batch_reduce(data, op).unwrap_or_else(|e| {
            tracing::warn!(error = %e, "GPU reduce failed, falling back to CPU");
            batch_reduce_cpu(data, op)
        })
    }
    #[cfg(not(feature = "gpu"))]
    {
        batch_reduce_cpu(data, op)
    }
}

/// CPU reduce 回退
pub fn batch_reduce_cpu(data: &[f32], op: ReduceOp) -> f32 {
    if data.is_empty() {
        return match op {
            ReduceOp::Sum | ReduceOp::Count => 0.0,
            ReduceOp::Min | ReduceOp::Max => f32::NAN,
        };
    }
    match op {
        ReduceOp::Sum => data.iter().sum(),
        ReduceOp::Min => data.iter().copied().fold(f32::INFINITY, f32::min),
        ReduceOp::Max => data.iter().copied().fold(f32::NEG_INFINITY, f32::max),
        ReduceOp::Count => data.len() as f32,
    }
}

#[cfg(feature = "gpu")]
impl GpuContext {
    /// GPU 两阶段 reduce
    ///
    /// Phase 0: WG = ceil(n/256) 个 workgroup，每个 reduce 256 元素 → scratch[WG]
    /// Phase 1: 1 个 workgroup，stride 累加 scratch → result[1]
    ///
    /// 最大支持 n = 256 × 256 × stride ≈ 16M+ 元素
    pub fn batch_reduce(&self, data: &[f32], op: ReduceOp) -> Result<f32, String> {
        let n = data.len();
        if n == 0 {
            return Ok(match op {
                ReduceOp::Sum | ReduceOp::Count => 0.0,
                ReduceOp::Min | ReduceOp::Max => f32::NAN,
            });
        }

        const WG_SIZE: u32 = 256;
        let wg_count = (n as u32).div_ceil(WG_SIZE);

        self.wait_fence()?;

        let data_bytes = (n * 4) as u64;
        let result_bytes = 4u64;
        let scratch_bytes = (wg_count as u64) * 4;

        let data_buf = self.create_buffer(data_bytes, vk::BufferUsageFlags::STORAGE_BUFFER)?;
        let result_buf = self.create_buffer(
            result_bytes,
            vk::BufferUsageFlags::STORAGE_BUFFER | vk::BufferUsageFlags::TRANSFER_SRC,
        )?;
        let scratch_buf =
            self.create_buffer(scratch_bytes, vk::BufferUsageFlags::STORAGE_BUFFER)?;

        self.upload_buffer(data_buf, data)?;
        self.bind_buffer_memory_default(result_buf)?;
        self.bind_buffer_memory_default(scratch_buf)?;

        // ── Phase 0: per-workgroup reduce ──
        let ds0 = self.allocate_reduce_descriptors(
            data_buf,
            data_bytes,
            result_buf,
            result_bytes,
            scratch_buf,
            scratch_bytes,
        )?;
        let push0 = [
            (n as u32).to_le_bytes(),
            (op as u32).to_le_bytes(),
            0u32.to_le_bytes(), // phase = 0
            0u32.to_le_bytes(),
        ]
        .concat();
        self.record_dispatch(
            self.reduce_pipeline,
            self.reduce_pipeline_layout,
            &[ds0],
            &push0,
            wg_count,
        )?;
        self.submit_and_wait()?;

        // ── Phase 1: final reduce（1 个 workgroup）──
        let ds1 = self.allocate_reduce_descriptors(
            data_buf,
            data_bytes,
            result_buf,
            result_bytes,
            scratch_buf,
            scratch_bytes,
        )?;
        let push1 = [
            wg_count.to_le_bytes(), // n = scratch 元素数
            (op as u32).to_le_bytes(),
            1u32.to_le_bytes(), // phase = 1
            0u32.to_le_bytes(),
        ]
        .concat();
        self.record_dispatch(
            self.reduce_pipeline,
            self.reduce_pipeline_layout,
            &[ds1],
            &push1,
            1, // 单 workgroup
        )?;
        self.submit_and_wait()?;

        let result = self.download_buffer(result_buf, 1)?;
        self.destroy_buffer(data_buf);
        self.destroy_buffer(result_buf);
        self.destroy_buffer(scratch_buf);

        Ok(result[0])
    }

    /// 分配并更新 reduce 描述符集（3 binding：data, result, scratch）
    fn allocate_reduce_descriptors(
        &self,
        data_buf: vk::Buffer,
        data_bytes: u64,
        result_buf: vk::Buffer,
        result_bytes: u64,
        scratch_buf: vk::Buffer,
        scratch_bytes: u64,
    ) -> Result<vk::DescriptorSet, String> {
        // SAFETY: self.reduce_desc_pool 为合法 descriptor pool；reset 清空后由后续 write 重新填充。
        unsafe {
            self.device
                .reset_descriptor_pool(self.reduce_desc_pool, vk::DescriptorPoolResetFlags::empty())
        }
        .map_err(|e| format!("Failed to reset reduce descriptor pool: {}", e))?;
        let ds_alloc = vk::DescriptorSetAllocateInfo::default()
            .descriptor_pool(self.reduce_desc_pool)
            .set_layouts(std::slice::from_ref(&self.reduce_descriptor_set_layout));
        // SAFETY: self.reduce_desc_pool 与 ds_alloc.set_layouts（reduce_descriptor_set_layout）合法；分配 1 个描述符集，ds[0] 必然存在。
        let ds = unsafe { self.device.allocate_descriptor_sets(&ds_alloc) }
            .map_err(|e| format!("Failed to allocate reduce descriptor sets: {}", e))?;
        let infos = [
            vk::DescriptorBufferInfo::default()
                .buffer(data_buf)
                .offset(0)
                .range(data_bytes),
            vk::DescriptorBufferInfo::default()
                .buffer(result_buf)
                .offset(0)
                .range(result_bytes),
            vk::DescriptorBufferInfo::default()
                .buffer(scratch_buf)
                .offset(0)
                .range(scratch_bytes),
        ];
        let writes: Vec<_> = (0..3)
            .map(|i| {
                vk::WriteDescriptorSet::default()
                    .dst_set(ds[0])
                    .dst_binding(i as u32)
                    .descriptor_type(vk::DescriptorType::STORAGE_BUFFER)
                    .buffer_info(std::slice::from_ref(&infos[i]))
            })
            .collect();
        // SAFETY: writes 中每个 WriteDescriptorSet 指向合法 descriptor set 与已 bind 内存的 buffer（data/result/scratch 容量已校验）；dst_binding 在 layout 范围内，更新无副作用。
        unsafe {
            self.device.update_descriptor_sets(&writes, &[]);
        }
        Ok(ds[0])
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cpu_reduce_sum() {
        let data = vec![1.0f32, 2.0, 3.0, 4.0, 5.0];
        assert!((batch_reduce_cpu(&data, ReduceOp::Sum) - 15.0).abs() < 1e-6);
    }

    #[test]
    fn cpu_reduce_min() {
        let data = vec![3.0f32, 1.0, 4.0, 1.5, 9.0];
        assert!((batch_reduce_cpu(&data, ReduceOp::Min) - 1.0).abs() < 1e-6);
    }

    #[test]
    fn cpu_reduce_max() {
        let data = vec![3.0f32, 1.0, 4.0, 1.5, 9.0];
        assert!((batch_reduce_cpu(&data, ReduceOp::Max) - 9.0).abs() < 1e-6);
    }

    #[test]
    fn cpu_reduce_count() {
        let data = vec![1.0f32; 100];
        assert!((batch_reduce_cpu(&data, ReduceOp::Count) - 100.0).abs() < 1e-6);
    }

    #[test]
    fn cpu_reduce_empty() {
        let data: Vec<f32> = vec![];
        assert_eq!(batch_reduce_cpu(&data, ReduceOp::Sum), 0.0);
        assert_eq!(batch_reduce_cpu(&data, ReduceOp::Count), 0.0);
        assert!(batch_reduce_cpu(&data, ReduceOp::Min).is_nan());
    }

    #[test]
    fn cpu_reduce_large() {
        let data: Vec<f32> = (0..1000).map(|i| i as f32).collect();
        let sum = batch_reduce_cpu(&data, ReduceOp::Sum);
        assert!((sum - 499500.0).abs() < 1.0); // 0+1+...+999
    }
}
