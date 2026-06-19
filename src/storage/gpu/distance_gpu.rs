/// GPU 批量 L2/余弦距离计算
///
/// 实现说明：批量上传 + 同步计算（非分块流水线）
/// 参考：FlashANNS (SIGMOD 2026) 的分块加载 + 流水线重叠思想，
/// 但当前实现为一次性整体上传 + submit_and_wait 同步等待，
/// 尚未实现 upload[i] 与 compute[i-1] 的流水线重叠。
/// 使用 Vulkan Compute Shader 实现批量向量距离计算
use super::types::GpuContext;

#[cfg(feature = "gpu")]
use ash::vk;

#[cfg(feature = "gpu")]
impl GpuContext {
    /// 分配并更新 3-binding 距离描述符集
    #[allow(clippy::too_many_arguments)]
    fn allocate_distance_descriptors(
        &self,
        desc_pool: vk::DescriptorPool,
        ds_layout: &vk::DescriptorSetLayout,
        buf0: vk::Buffer,
        range0: u64,
        buf1: vk::Buffer,
        range1: u64,
        buf2: vk::Buffer,
        range2: u64,
    ) -> Result<vk::DescriptorSet, String> {
        unsafe {
            self.device
                .reset_descriptor_pool(desc_pool, vk::DescriptorPoolResetFlags::empty())
        }
        .map_err(|e| format!("Failed to reset descriptor pool: {}", e))?;
        let ds_alloc = vk::DescriptorSetAllocateInfo::default()
            .descriptor_pool(desc_pool)
            .set_layouts(std::slice::from_ref(ds_layout));
        let ds = unsafe { self.device.allocate_descriptor_sets(&ds_alloc) }
            .map_err(|e| format!("Failed to allocate descriptor sets: {}", e))?;
        let infos = [
            vk::DescriptorBufferInfo::default()
                .buffer(buf0)
                .offset(0)
                .range(range0),
            vk::DescriptorBufferInfo::default()
                .buffer(buf1)
                .offset(0)
                .range(range1),
            vk::DescriptorBufferInfo::default()
                .buffer(buf2)
                .offset(0)
                .range(range2),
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
        unsafe {
            self.device.update_descriptor_sets(&writes, &[]);
        }
        Ok(ds[0])
    }

    /// GPU 批量 L2 距离计算（持久化资源复用）
    pub fn batch_distance_l2(
        &self,
        query: &[f32],
        data: &[f32],
        dim: usize,
    ) -> Result<Vec<f32>, String> {
        let count = data.len() / dim;
        if count == 0 {
            return Ok(vec![]);
        }
        let query_bytes = (query.len() * 4) as u64;
        let data_bytes = (data.len() * 4) as u64;
        let dist_bytes = (count * 4) as u64;
        self.wait_fence()?;
        let query_buf = self.create_buffer(query_bytes, vk::BufferUsageFlags::STORAGE_BUFFER)?;
        let data_buf = self.create_buffer(data_bytes, vk::BufferUsageFlags::STORAGE_BUFFER)?;
        let dist_buf = self.create_buffer(
            dist_bytes,
            vk::BufferUsageFlags::STORAGE_BUFFER | vk::BufferUsageFlags::TRANSFER_SRC,
        )?;
        self.upload_buffer(query_buf, query)?;
        self.upload_buffer(data_buf, data)?;
        let ds = self.allocate_distance_descriptors(
            self.desc_pool,
            &self.descriptor_set_layout,
            query_buf,
            query_bytes,
            data_buf,
            data_bytes,
            dist_buf,
            dist_bytes,
        )?;
        let push = [(dim as u32).to_le_bytes(), (count as u32).to_le_bytes()].concat();
        let wg = (count as u32).div_ceil(256);
        self.record_dispatch(self.pipeline, self.pipeline_layout, &[ds], &push, wg)?;
        self.submit_and_wait()?;
        let result = self.download_buffer(dist_buf, count)?;
        self.destroy_buffer(query_buf);
        self.destroy_buffer(data_buf);
        self.destroy_buffer(dist_buf);
        Ok(result)
    }

    /// GPU 批量余弦距离计算（1 - cosine_similarity）
    pub fn batch_distance_cosine(
        &self,
        query: &[f32],
        data: &[f32],
        dim: usize,
    ) -> Result<Vec<f32>, String> {
        let count = data.len() / dim;
        if count == 0 {
            return Ok(vec![]);
        }
        let query_bytes = (query.len() * 4) as u64;
        let data_bytes = (data.len() * 4) as u64;
        let dist_bytes = (count * 4) as u64;
        self.wait_fence()?;
        let query_buf = self.create_buffer(query_bytes, vk::BufferUsageFlags::STORAGE_BUFFER)?;
        let data_buf = self.create_buffer(data_bytes, vk::BufferUsageFlags::STORAGE_BUFFER)?;
        let dist_buf = self.create_buffer(
            dist_bytes,
            vk::BufferUsageFlags::STORAGE_BUFFER | vk::BufferUsageFlags::TRANSFER_SRC,
        )?;
        self.upload_buffer(query_buf, query)?;
        self.upload_buffer(data_buf, data)?;
        let ds = self.allocate_distance_descriptors(
            self.cos_desc_pool,
            &self.cos_descriptor_set_layout,
            query_buf,
            query_bytes,
            data_buf,
            data_bytes,
            dist_buf,
            dist_bytes,
        )?;
        let push = [(dim as u32).to_le_bytes(), (count as u32).to_le_bytes()].concat();
        let wg = (count as u32).div_ceil(256);
        self.record_dispatch(
            self.cos_pipeline,
            self.cos_pipeline_layout,
            &[ds],
            &push,
            wg,
        )?;
        self.submit_and_wait()?;
        let result = self.download_buffer(dist_buf, count)?;
        self.destroy_buffer(query_buf);
        self.destroy_buffer(data_buf);
        self.destroy_buffer(dist_buf);
        Ok(result)
    }
}
