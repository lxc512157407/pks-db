/// GPU 批量 SM3 哈希计算
///
/// 使用 Vulkan Compute Shader 实现密码学哈希并行计算
/// 输入：count 个 512-bit 消息块（每个 16 × u32，大端序）
/// 输出：count 个 256-bit 哈希值（每个 8 × u32）
use super::types::GpuContext;

#[cfg(feature = "gpu")]
use ash::vk;

#[cfg(feature = "gpu")]
impl GpuContext {
    /// 分配并更新 SM3 描述符集（2 binding：messages, hashes）
    fn allocate_sm3_descriptors(
        &self,
        msg_buf: vk::Buffer,
        msg_bytes: u64,
        hash_buf: vk::Buffer,
        hash_bytes: u64,
    ) -> Result<vk::DescriptorSet, String> {
        // SAFETY: self.sm3_desc_pool 为合法 descriptor pool；reset 清空后由后续 write 重新填充。
        unsafe {
            self.device
                .reset_descriptor_pool(self.sm3_desc_pool, vk::DescriptorPoolResetFlags::empty())
        }
        .map_err(|e| format!("Failed to reset SM3 descriptor pool: {}", e))?;
        let ds_alloc = vk::DescriptorSetAllocateInfo::default()
            .descriptor_pool(self.sm3_desc_pool)
            .set_layouts(std::slice::from_ref(&self.sm3_descriptor_set_layout));
        // SAFETY: self.sm3_desc_pool 与 ds_alloc.set_layouts（sm3_descriptor_set_layout）合法；分配 1 个描述符集，ds[0] 必然存在。
        let ds = unsafe { self.device.allocate_descriptor_sets(&ds_alloc) }
            .map_err(|e| format!("Failed to allocate SM3 descriptor sets: {}", e))?;
        let msg_info = vk::DescriptorBufferInfo::default()
            .buffer(msg_buf)
            .offset(0)
            .range(msg_bytes);
        let hash_info = vk::DescriptorBufferInfo::default()
            .buffer(hash_buf)
            .offset(0)
            .range(hash_bytes);
        let writes = [
            vk::WriteDescriptorSet::default()
                .dst_set(ds[0])
                .dst_binding(0)
                .descriptor_type(vk::DescriptorType::STORAGE_BUFFER)
                .buffer_info(std::slice::from_ref(&msg_info)),
            vk::WriteDescriptorSet::default()
                .dst_set(ds[0])
                .dst_binding(1)
                .descriptor_type(vk::DescriptorType::STORAGE_BUFFER)
                .buffer_info(std::slice::from_ref(&hash_info)),
        ];
        // SAFETY: writes 中每个 WriteDescriptorSet 指向合法 descriptor set 与已 bind 内存的 buffer（msg/hash 容量已校验）；dst_binding 在 layout 范围内，更新无副作用。
        unsafe {
            self.device.update_descriptor_sets(&writes, &[]);
        }
        Ok(ds[0])
    }

    /// GPU 批量 SM3 哈希计算（持久化 SM3 pipeline）
    pub fn batch_sm3_hash(&self, messages: &[u32]) -> Result<Vec<u32>, String> {
        let count = messages.len() / 16;
        if count == 0 {
            return Ok(vec![]);
        }
        let msg_bytes = (messages.len() * 4) as u64;
        let hash_bytes = (count * 8 * 4) as u64;
        self.wait_fence()?;
        let msg_buf = self.create_buffer(msg_bytes, vk::BufferUsageFlags::STORAGE_BUFFER)?;
        let hash_buf = self.create_buffer(
            hash_bytes,
            vk::BufferUsageFlags::STORAGE_BUFFER | vk::BufferUsageFlags::TRANSFER_SRC,
        )?;
        self.upload_buffer_u32(msg_buf, messages)?;
        self.bind_buffer_memory_default(hash_buf)?;
        let ds = self.allocate_sm3_descriptors(msg_buf, msg_bytes, hash_buf, hash_bytes)?;
        let wg = (count as u32).div_ceil(256);
        self.record_dispatch(
            self.sm3_pipeline,
            self.sm3_pipeline_layout,
            &[ds],
            &(count as u32).to_le_bytes(),
            wg,
        )?;
        self.submit_and_wait()?;
        let result = self.download_buffer_u32(hash_buf, count * 8)?;
        self.destroy_buffer(msg_buf);
        self.destroy_buffer(hash_buf);
        Ok(result)
    }
}
