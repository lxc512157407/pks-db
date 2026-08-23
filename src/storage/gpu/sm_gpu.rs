/// GPU 批量 SM2/SM9 标量乘法
///
/// 使用 Vulkan Compute Shader 实现椭圆曲线标量乘法
/// SM2 和 SM9 共享相同的 6-binding 接口，仅 shader 不同
/// 性能优化：EC buffer 池化复用，消除每次 dispatch 的 create/destroy 开销
use super::types::{EcBuffers, GpuContext};

#[cfg(feature = "gpu")]
use ash::vk;

/// SM2/SM9 标量乘法结果：(result_x, result_y, infinity_flag)
#[cfg(feature = "gpu")]
type EcMulResult = (Vec<u32>, Vec<u32>, Vec<u32>);

/// EC 输入数据（4 字节数 + 3 切片），与 EcBuffers 句柄组配对
#[cfg(feature = "gpu")]
#[derive(Copy, Clone)]
struct EcDescriptorInputs<'a> {
    scalar_bytes: u64,
    point_bytes: u64,
    result_bytes: u64,
    inf_bytes: u64,
    scalars: &'a [u32],
    base_x: &'a [u32],
    base_y: &'a [u32],
}

#[cfg(feature = "gpu")]
impl GpuContext {
    /// 从池中获取 EC buffer，容量不足时按需扩容重建
    ///
    /// px_buf/py_buf 固定 32 字节，scalar/result/inf 按 batch 大小只增不减。
    /// 首次调用创建 6 个 buffer 并绑定输出内存；后续调用零开销复用。
    fn acquire_ec_buffers(
        &self,
        scalar_bytes: u64,
        result_bytes: u64,
        inf_bytes: u64,
    ) -> Result<(), String> {
        let mut pool = self.ec_pool.lock();
        let need_rebuild = pool.bufs.is_none()
            || pool.scalar_cap < scalar_bytes
            || pool.result_cap < result_bytes
            || pool.inf_cap < inf_bytes;
        if !need_rebuild {
            return Ok(());
        }
        // 容量不足或首次：销毁旧 buffer 后重建
        if let Some(old) = pool.bufs.take() {
            self.destroy_buffer(old.scalar_buf);
            self.destroy_buffer(old.px_buf);
            self.destroy_buffer(old.py_buf);
            self.destroy_buffer(old.rx_buf);
            self.destroy_buffer(old.ry_buf);
            self.destroy_buffer(old.inf_buf);
        }
        let storage = vk::BufferUsageFlags::STORAGE_BUFFER;
        let transfer = vk::BufferUsageFlags::TRANSFER_SRC;
        let bufs = EcBuffers {
            scalar_buf: self.create_buffer(scalar_bytes, storage)?,
            px_buf: self.create_buffer(32, storage)?,
            py_buf: self.create_buffer(32, storage)?,
            rx_buf: self.create_buffer(result_bytes, storage | transfer)?,
            ry_buf: self.create_buffer(result_bytes, storage | transfer)?,
            inf_buf: self.create_buffer(inf_bytes, storage | transfer)?,
        };
        // 输出 buffer 绑定内存（GPU 写入目标，必须在使用前 bind；只需首次绑定）
        self.bind_buffer_memory_default(bufs.rx_buf)?;
        self.bind_buffer_memory_default(bufs.ry_buf)?;
        self.bind_buffer_memory_default(bufs.inf_buf)?;
        pool.scalar_cap = scalar_bytes;
        pool.result_cap = result_bytes;
        pool.inf_cap = inf_bytes;
        pool.bufs = Some(bufs);
        Ok(())
    }

    /// 上传 EC 输入数据并分配描述符集
    fn setup_ec_descriptors(
        &self,
        bufs: &EcBuffers,
        desc_pool: vk::DescriptorPool,
        ds_layout: &vk::DescriptorSetLayout,
        inputs: &EcDescriptorInputs,
    ) -> Result<vk::DescriptorSet, String> {
        let EcDescriptorInputs {
            scalar_bytes,
            point_bytes,
            result_bytes,
            inf_bytes,
            scalars,
            base_x,
            base_y,
        } = *inputs;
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

    /// GPU 批量 SM2 标量乘法（持久化 SM2 pipeline）
    pub fn batch_sm2_scalar_mul(
        &self,
        scalars: &[u32],
        base_x: &[u32],
        base_y: &[u32],
    ) -> Result<EcMulResult, String> {
        self.batch_ec_mul_generic(
            scalars,
            base_x,
            base_y,
            self.sm2_desc_pool,
            &self.sm2_descriptor_set_layout,
            self.sm2_pipeline,
            self.sm2_pipeline_layout,
        )
    }

    /// GPU 批量 SM9 标量乘法（持久化 SM9 pipeline）
    pub fn batch_sm9_scalar_mul(
        &self,
        scalars: &[u32],
        base_x: &[u32],
        base_y: &[u32],
    ) -> Result<EcMulResult, String> {
        self.batch_ec_mul_generic(
            scalars,
            base_x,
            base_y,
            self.sm9_desc_pool,
            &self.sm9_descriptor_set_layout,
            self.sm9_pipeline,
            self.sm9_pipeline_layout,
        )
    }

    /// GPU9: 批量 EC 标量乘法公共实现（消除 batch_sm2/batch_sm9 重复）
    ///
    /// buffer 池化优化：首次调用创建 buffer，后续零开销复用（仅扩容时重建）。
    /// SM2/SM9 共享同一池（同步 submit_and_wait 保证无并发冲突）。
    #[allow(clippy::too_many_arguments)]
    fn batch_ec_mul_generic(
        &self,
        scalars: &[u32],
        base_x: &[u32],
        base_y: &[u32],
        desc_pool: vk::DescriptorPool,
        ds_layout: &vk::DescriptorSetLayout,
        pipeline: vk::Pipeline,
        pipeline_layout: vk::PipelineLayout,
    ) -> Result<EcMulResult, String> {
        let count = scalars.len() / 8;
        if count == 0 || base_x.len() != 8 || base_y.len() != 8 {
            return Ok((vec![], vec![], vec![]));
        }
        let scalar_bytes = (scalars.len() * 4) as u64;
        let result_bytes = (count * 8 * 4) as u64;
        let inf_bytes = (count * 4) as u64;
        self.wait_fence()?;
        // 从池获取 buffer（首次创建/扩容，后续零开销复用）
        self.acquire_ec_buffers(scalar_bytes, result_bytes, inf_bytes)?;
        // 拷出 buffer handle（Copy），立即释放池锁避免持锁期间 GPU 阻塞
        let bufs = self
            .ec_pool
            .lock()
            .bufs
            .as_ref()
            .copied()
            .expect("acquire_ec_buffers guarantees Some");
        // 上传输入 + 描述符（upload 复用已绑定内存，零分配）
        let ds = self.setup_ec_descriptors(
            &bufs,
            desc_pool,
            ds_layout,
            &EcDescriptorInputs {
                scalar_bytes,
                point_bytes: 32,
                result_bytes,
                inf_bytes,
                scalars,
                base_x,
                base_y,
            },
        )?;
        let wg = (count as u32).div_ceil(64);
        self.record_dispatch(
            pipeline,
            pipeline_layout,
            &[ds],
            &(count as u32).to_le_bytes(),
            wg,
        )?;
        self.submit_and_wait()?;
        // 下载结果（bufs 是 Copy 的 handle，无需重新锁池）
        let result_x = self.download_buffer_u32(bufs.rx_buf, count * 8)?;
        let result_y = self.download_buffer_u32(bufs.ry_buf, count * 8)?;
        let result_inf = self.download_buffer_u32(bufs.inf_buf, count)?;
        Ok((result_x, result_y, result_inf))
    }
}
