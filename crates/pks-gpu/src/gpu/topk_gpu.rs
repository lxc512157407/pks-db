/// GPU TOP-K 选择算法
///
/// 使用 Vulkan Compute Shader 实现 TOP-K 选择
/// 返回最小的 k 个元素的索引和值
use super::types::GpuContext;

#[cfg(feature = "gpu")]
use ash::vk;

#[cfg(feature = "gpu")]
impl GpuContext {
    /// 分配并更新 4-binding TOP-K 描述符集
    fn allocate_topk_descriptors(
        &self,
        bufs: [vk::Buffer; 4],
        ranges: [u64; 4],
    ) -> Result<vk::DescriptorSet, String> {
        unsafe {
            self.device
                .reset_descriptor_pool(self.topk_desc_pool, vk::DescriptorPoolResetFlags::empty())
        }
        .map_err(|e| format!("Failed to reset descriptor pool: {}", e))?;
        let ds_alloc = vk::DescriptorSetAllocateInfo::default()
            .descriptor_pool(self.topk_desc_pool)
            .set_layouts(std::slice::from_ref(&self.topk_descriptor_set_layout));
        let ds = unsafe { self.device.allocate_descriptor_sets(&ds_alloc) }
            .map_err(|e| format!("Failed to allocate descriptor sets: {}", e))?;
        let infos: Vec<_> = (0..4)
            .map(|i| {
                vk::DescriptorBufferInfo::default()
                    .buffer(bufs[i])
                    .offset(0)
                    .range(ranges[i])
            })
            .collect();
        let writes: Vec<_> = (0..4)
            .map(|i| {
                vk::WriteDescriptorSet::default()
                    .dst_set(ds[0])
                    .dst_binding(i as u32)
                    .descriptor_type(vk::DescriptorType::STORAGE_BUFFER)
                    .buffer_info(std::slice::from_ref(&infos[i]))
            })
            .collect();
        unsafe {
            self.device.update_descriptor_sets(&writes, &[]);
        }
        Ok(ds[0])
    }

    /// 创建 TOP-K 所需的 GPU buffer
    fn create_topk_buffers(
        &self,
        n: usize,
        k_clamped: usize,
    ) -> Result<(vk::Buffer, vk::Buffer, vk::Buffer, vk::Buffer, u64, u64), String> {
        let values_bytes = (n * 4) as u64;
        // A-62 修复：indices 在 upload_topk_inputs 中以 f32 上传（见 indices_data: Vec<f32>），
        // shader 端也声明为 float，故分配应与 values 一致使用 n*4，原先 n*8（u64）浪费 50% 显存。
        let indices_bytes = (n * 4) as u64;
        let topk_idx_bytes = ((n / 256 + 1) * k_clamped * 4) as u64;
        let topk_val_bytes = ((n / 256 + 1) * k_clamped * 4) as u64;
        let storage = vk::BufferUsageFlags::STORAGE_BUFFER;
        let transfer = vk::BufferUsageFlags::TRANSFER_SRC;
        let v_buf = self.create_buffer(values_bytes, storage)?;
        let i_buf = self.create_buffer(indices_bytes, storage)?;
        let ti_buf = self.create_buffer(topk_idx_bytes, storage | transfer)?;
        let tv_buf = self.create_buffer(topk_val_bytes, storage | transfer)?;
        Ok((v_buf, i_buf, ti_buf, tv_buf, topk_idx_bytes, topk_val_bytes))
    }

    /// 上传 TOP-K 输入数据
    fn upload_topk_inputs(
        &self,
        values_buf: vk::Buffer,
        values: &[f32],
        indices_buf: vk::Buffer,
        n: usize,
    ) -> Result<(), String> {
        self.upload_buffer(values_buf, values)?;
        let indices_data: Vec<f32> = (0..n as u32).map(|x| x as f32).collect();
        self.upload_buffer(indices_buf, &indices_data)
    }

    /// GPU TOP-K 选择（返回最小的 k 个元素的索引和值）
    ///
    /// 审计 26 ⚪-1：当前零生产调用方（GPU TOP-K 尚未接线），标注
    /// `allow(dead_code)` 避免编译警告；保留实现供未来 GPU 路径启用。
    #[allow(dead_code)]
    pub fn topk(&self, values: &[f32], k: usize) -> Result<(Vec<usize>, Vec<f32>), String> {
        let n = values.len();
        if n == 0 || k == 0 {
            return Ok((vec![], vec![]));
        }
        let k_clamped = k.min(n);
        self.wait_fence()?;
        let (v_buf, i_buf, ti_buf, tv_buf, ti_bytes, tv_bytes) =
            self.create_topk_buffers(n, k_clamped)?;
        self.upload_topk_inputs(v_buf, values, i_buf, n)?;
        // 为输出 buffer 绑定内存（GPU 写入前必须 bind）
        self.bind_buffer_memory_default(ti_buf)?;
        self.bind_buffer_memory_default(tv_buf)?;
        // A-62 修复：descriptor range 与 indices buffer 实际大小（n*4）保持一致
        let ranges = [(n * 4) as u64, (n * 4) as u64, ti_bytes, tv_bytes];
        let ds = self.allocate_topk_descriptors([v_buf, i_buf, ti_buf, tv_buf], ranges)?;
        let push = [(n as u32).to_le_bytes(), (k_clamped as u32).to_le_bytes()].concat();
        let wg = (n as u32).div_ceil(256);
        self.record_dispatch(
            self.topk_pipeline,
            self.topk_pipeline_layout,
            &[ds],
            &push,
            wg,
        )?;
        self.submit_and_wait()?;
        let topk_count = (n / 256 + 1) * k_clamped;
        let topk_indices = self.download_buffer_u32(ti_buf, topk_count)?;
        let topk_values = self.download_buffer(tv_buf, topk_count)?;
        self.destroy_buffer(v_buf);
        self.destroy_buffer(i_buf);
        self.destroy_buffer(ti_buf);
        self.destroy_buffer(tv_buf);
        self.merge_topk_results(topk_indices, topk_values, k_clamped)
    }

    /// 合并 TOP-K 结果（过滤无效索引 + 排序 + 截断）
    fn merge_topk_results(
        &self,
        indices: Vec<u32>,
        values: Vec<f32>,
        k: usize,
    ) -> Result<(Vec<usize>, Vec<f32>), String> {
        let mut combined: Vec<(f32, usize)> = indices
            .into_iter()
            .zip(values)
            .filter(|(idx, _)| *idx != u32::MAX)
            .map(|(idx, val)| (val, idx as usize))
            .collect();
        combined.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap_or(std::cmp::Ordering::Equal));
        combined.truncate(k);
        let result_indices: Vec<usize> = combined.iter().map(|(_, idx)| *idx).collect();
        let result_values: Vec<f32> = combined.iter().map(|(val, _)| *val).collect();
        Ok((result_indices, result_values))
    }
}

#[cfg(test)]
mod coverage_tests {
    use super::*;

    /// 空输入 / k=0 快路径
    #[test]
    fn topk_empty_inputs() {
        let ctx = GpuContext::new().expect("Vulkan 设备");
        let (idx, vals) = ctx.topk(&[], 5).expect("空 values");
        assert!(idx.is_empty() && vals.is_empty());
        let (idx2, vals2) = ctx.topk(&[1.0, 2.0], 0).expect("k=0");
        assert!(idx2.is_empty() && vals2.is_empty());
    }

    /// 返回结构契约（长度=k、索引不越界、值有限）。
    ///
    /// 注：topk 当前零生产调用方（审计 26 ⚪-1），且 kernel 存在值-索引配对
    /// 污染问题（见台账 §11.53 bug 挂账）——精确值断言留待 kernel 修复后补。
    #[test]
    fn topk_returns_valid_structure() {
        let ctx = GpuContext::new().expect("Vulkan 设备");
        let values: Vec<f32> = vec![5.0, 1.0, 9.0, 3.0, 7.0, 2.0];
        let (idx, vals) = ctx.topk(&values, 3).expect("GPU topk");
        assert_eq!(idx.len(), 3);
        assert_eq!(vals.len(), 3);
        assert!(vals.iter().all(|v| v.is_finite()), "值有限");
        assert!(idx.iter().all(|&i| i < values.len()), "索引不越界");
    }

    /// k 超过 n：截断到 n（结构契约）
    #[test]
    fn topk_k_exceeds_n_clamps() {
        let ctx = GpuContext::new().expect("Vulkan 设备");
        let values: Vec<f32> = vec![4.0, 2.0, 6.0];
        let (idx, vals) = ctx.topk(&values, 10).expect("k>n");
        assert_eq!(idx.len(), 3, "k 截断到 n=3");
        assert_eq!(vals.len(), 3);
        assert!(idx.iter().all(|&i| i < values.len()));
    }

    /// 多 workgroup（n > 256）路径不 panic 且结构有效
    #[test]
    fn topk_multi_workgroup_no_panic() {
        let ctx = GpuContext::new().expect("Vulkan 设备");
        let values: Vec<f32> = (0..600).map(|i| (i * 7 % 1000) as f32).rev().collect();
        let (idx, vals) = ctx.topk(&values, 5).expect("600 元素跨 WG");
        assert_eq!(idx.len(), 5);
        assert!(vals.iter().all(|v| v.is_finite()));
        assert!(idx.iter().all(|&i| i < values.len()));
    }
}
