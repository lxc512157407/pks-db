/// GPU 批量 SM2/SM9 标量乘法
///
/// 使用 Vulkan Compute Shader 实现椭圆曲线标量乘法
/// SM2 和 SM9 共享相同的 6-binding 接口，仅 shader 不同
use super::types::GpuContext;

#[cfg(feature = "gpu")]
use ash::vk;

/// SM2/SM9 标量乘法结果：(result_x, result_y, infinity_flag)
#[cfg(feature = "gpu")]
type EcMulResult = (Vec<u32>, Vec<u32>, Vec<u32>);

/// EC 标量乘法的 buffer 集合
#[cfg(feature = "gpu")]
struct EcBuffers {
    scalar_buf: vk::Buffer,
    px_buf: vk::Buffer,
    py_buf: vk::Buffer,
    rx_buf: vk::Buffer,
    ry_buf: vk::Buffer,
    inf_buf: vk::Buffer,
}

#[cfg(feature = "gpu")]
impl GpuContext {
    /// 创建 EC 标量乘法所需的 GPU buffer
    fn create_ec_buffers(
        &self,
        scalar_bytes: u64,
        point_bytes: u64,
        result_bytes: u64,
        inf_bytes: u64,
    ) -> Result<EcBuffers, String> {
        let storage = vk::BufferUsageFlags::STORAGE_BUFFER;
        let transfer = vk::BufferUsageFlags::TRANSFER_SRC;
        Ok(EcBuffers {
            scalar_buf: self.create_buffer(scalar_bytes, storage)?,
            px_buf: self.create_buffer(point_bytes, storage)?,
            py_buf: self.create_buffer(point_bytes, storage)?,
            rx_buf: self.create_buffer(result_bytes, storage | transfer)?,
            ry_buf: self.create_buffer(result_bytes, storage | transfer)?,
            inf_buf: self.create_buffer(inf_bytes, storage | transfer)?,
        })
    }

    /// 上传 EC 输入数据并分配描述符集
    #[allow(clippy::too_many_arguments)]
    fn setup_ec_descriptors(
        &self,
        bufs: &EcBuffers,
        desc_pool: vk::DescriptorPool,
        ds_layout: &vk::DescriptorSetLayout,
        scalar_bytes: u64,
        point_bytes: u64,
        result_bytes: u64,
        inf_bytes: u64,
        scalars: &[u32],
        base_x: &[u32],
        base_y: &[u32],
    ) -> Result<vk::DescriptorSet, String> {
        self.upload_buffer_u32(bufs.scalar_buf, scalars)?;
        self.upload_buffer_u32(bufs.px_buf, base_x)?;
        self.upload_buffer_u32(bufs.py_buf, base_y)?;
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
        let buf_infos = [
            vk::DescriptorBufferInfo::default()
                .buffer(bufs.scalar_buf)
                .offset(0)
                .range(scalar_bytes),
            vk::DescriptorBufferInfo::default()
                .buffer(bufs.px_buf)
                .offset(0)
                .range(point_bytes),
            vk::DescriptorBufferInfo::default()
                .buffer(bufs.py_buf)
                .offset(0)
                .range(point_bytes),
            vk::DescriptorBufferInfo::default()
                .buffer(bufs.rx_buf)
                .offset(0)
                .range(result_bytes),
            vk::DescriptorBufferInfo::default()
                .buffer(bufs.ry_buf)
                .offset(0)
                .range(result_bytes),
            vk::DescriptorBufferInfo::default()
                .buffer(bufs.inf_buf)
                .offset(0)
                .range(inf_bytes),
        ];
        let writes: Vec<_> = (0..6)
            .map(|i| {
                vk::WriteDescriptorSet::default()
                    .dst_set(ds[0])
                    .dst_binding(i as u32)
                    .descriptor_type(vk::DescriptorType::STORAGE_BUFFER)
                    .buffer_info(std::slice::from_ref(&buf_infos[i]))
            })
            .collect();
        unsafe {
            self.device.update_descriptor_sets(&writes, &[]);
        }
        Ok(ds[0])
    }

    /// 释放 EC buffer
    fn destroy_ec_buffers(&self, bufs: &EcBuffers) {
        self.destroy_buffer(bufs.scalar_buf);
        self.destroy_buffer(bufs.px_buf);
        self.destroy_buffer(bufs.py_buf);
        self.destroy_buffer(bufs.rx_buf);
        self.destroy_buffer(bufs.ry_buf);
        self.destroy_buffer(bufs.inf_buf);
    }

    /// GPU 批量 SM2 标量乘法（持久化 SM2 pipeline）
    pub fn batch_sm2_scalar_mul(
        &self,
        scalars: &[u32],
        base_x: &[u32],
        base_y: &[u32],
    ) -> Result<EcMulResult, String> {
        let count = scalars.len() / 8;
        if count == 0 || base_x.len() != 8 || base_y.len() != 8 {
            return Ok((vec![], vec![], vec![]));
        }
        let scalar_bytes = (scalars.len() * 4) as u64;
        let point_bytes = 32u64;
        let result_bytes = (count * 8 * 4) as u64;
        let inf_bytes = (count * 4) as u64;
        self.wait_fence()?;
        let bufs = self.create_ec_buffers(scalar_bytes, point_bytes, result_bytes, inf_bytes)?;
        let ds = self.setup_ec_descriptors(
            &bufs,
            self.sm2_desc_pool,
            &self.sm2_descriptor_set_layout,
            scalar_bytes,
            point_bytes,
            result_bytes,
            inf_bytes,
            scalars,
            base_x,
            base_y,
        )?;
        let wg = (count as u32).div_ceil(64);
        self.record_dispatch(
            self.sm2_pipeline,
            self.sm2_pipeline_layout,
            &[ds],
            &(count as u32).to_le_bytes(),
            wg,
        )?;
        self.submit_and_wait()?;
        let result_x = self.download_buffer_u32(bufs.rx_buf, count * 8)?;
        let result_y = self.download_buffer_u32(bufs.ry_buf, count * 8)?;
        let result_inf = self.download_buffer_u32(bufs.inf_buf, count)?;
        self.destroy_ec_buffers(&bufs);
        Ok((result_x, result_y, result_inf))
    }

    /// GPU 批量 SM9 标量乘法（持久化 SM9 pipeline）
    pub fn batch_sm9_scalar_mul(
        &self,
        scalars: &[u32],
        base_x: &[u32],
        base_y: &[u32],
    ) -> Result<EcMulResult, String> {
        let count = scalars.len() / 8;
        if count == 0 || base_x.len() != 8 || base_y.len() != 8 {
            return Ok((vec![], vec![], vec![]));
        }
        let scalar_bytes = (scalars.len() * 4) as u64;
        let point_bytes = 32u64;
        let result_bytes = (count * 8 * 4) as u64;
        let inf_bytes = (count * 4) as u64;
        self.wait_fence()?;
        let bufs = self.create_ec_buffers(scalar_bytes, point_bytes, result_bytes, inf_bytes)?;
        let ds = self.setup_ec_descriptors(
            &bufs,
            self.sm9_desc_pool,
            &self.sm9_descriptor_set_layout,
            scalar_bytes,
            point_bytes,
            result_bytes,
            inf_bytes,
            scalars,
            base_x,
            base_y,
        )?;
        let wg = (count as u32).div_ceil(64);
        self.record_dispatch(
            self.sm9_pipeline,
            self.sm9_pipeline_layout,
            &[ds],
            &(count as u32).to_le_bytes(),
            wg,
        )?;
        self.submit_and_wait()?;
        let result_x = self.download_buffer_u32(bufs.rx_buf, count * 8)?;
        let result_y = self.download_buffer_u32(bufs.ry_buf, count * 8)?;
        let result_inf = self.download_buffer_u32(bufs.inf_buf, count)?;
        self.destroy_ec_buffers(&bufs);
        Ok((result_x, result_y, result_inf))
    }
}
