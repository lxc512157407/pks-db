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
        // SAFETY: desc_pool 为合法 descriptor pool；reset 清空后由后续 write 重新填充。
        unsafe {
            self.device
                .reset_descriptor_pool(desc_pool, vk::DescriptorPoolResetFlags::empty())
        }
        .map_err(|e| format!("Failed to reset descriptor pool: {}", e))?;
        let ds_alloc = vk::DescriptorSetAllocateInfo::default()
            .descriptor_pool(desc_pool)
            .set_layouts(std::slice::from_ref(ds_layout));
        // SAFETY: desc_pool 与 ds_layout（来自已创建的 descriptor set layout）合法；分配 1 个描述符集，ds[0] 必然存在。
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
        // SAFETY: writes 中每个 WriteDescriptorSet 指向合法 descriptor set 与已 bind 内存的 buffer（scalar/px/py/rx/ry/inf 容量已校验）；dst_binding 在 0..6 范围内，更新无副作用。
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

#[cfg(test)]
mod coverage_tests {
    use super::*;

    /// 输入未对齐守卫：base 非 8 字 → 空 results 快路径
    #[test]
    fn batch_ec_short_base_returns_empty() {
        let ctx = GpuContext::new().expect("Vulkan 设备");
        let r = ctx
            .batch_sm2_scalar_mul(&[1u32; 8], &[1, 2], &[3, 4])
            .expect("短 base 快路径 Ok");
        assert!(r.0.is_empty() && r.1.is_empty() && r.2.is_empty());
    }

    /// 批量：3 个标量（1/0/2）一次 dispatch，结果逐槽正确（k=0 标记无穷远）
    #[test]
    fn batch_sm2_multi_scalar_batching() {
        let ctx = GpuContext::new().expect("Vulkan 设备");
        let gx = vec![1u32; 8];
        let gy = vec![2u32; 8];
        let mut scalars = vec![1u32, 0, 0, 0, 0, 0, 0, 0];
        scalars.extend_from_slice(&[0u32; 8]);
        scalars.extend_from_slice(&[2u32, 0, 0, 0, 0, 0, 0, 0]);
        let (_rx, _ry, inf) = ctx
            .batch_sm2_scalar_mul(&scalars, &gx, &gy)
            .expect("GPU SM2 批量 3 槽");
        assert_eq!(inf, vec![0, 1, 0], "槽1 k=0 无穷远");
    }

    /// buffer 池化契约：连续两次调用（第二次容量足够）零重建复用
    #[test]
    fn batch_sm2_pool_reuse_second_call() {
        let ctx = GpuContext::new().expect("Vulkan 设备");
        let gx = vec![1u32; 8];
        let gy = vec![2u32; 8];
        let scalars = vec![1u32, 0, 0, 0, 0, 0, 0, 0];
        let r1 = ctx.batch_sm2_scalar_mul(&scalars, &gx, &gy).expect("首次（建池）");
        let r2 = ctx.batch_sm2_scalar_mul(&scalars, &gx, &gy).expect("二次（复用）");
        assert_eq!(r1.0, r2.0, "池化复用结果一致");
        assert_eq!(r1.2, r2.2);
    }

    /// k=0：无穷远标志置位
    #[test]
    fn batch_sm2_scalar_zero_sets_infinity_flag() {
        let ctx = GpuContext::new().expect("Vulkan 设备");
        let gx = vec![1u32; 8];
        let gy = vec![2u32; 8];
        let scalars = vec![0u32; 8];
        let (rx, _ry, inf) = ctx
            .batch_sm2_scalar_mul(&scalars, &gx, &gy)
            .expect("GPU SM2 标量乘 k=0");
        assert_eq!(inf[0], 1, "0·P = 无穷远点");
        assert!(rx.iter().all(|&w| w == 0), "无穷远坐标为零");
    }

    /// SM9 通道：可调用 + 与 SM2 共享池（连续调用不冲突）
    #[test]
    fn batch_sm9_shares_pool_with_sm2() {
        let ctx = GpuContext::new().expect("Vulkan 设备");
        let gx = vec![1u32; 8];
        let gy = vec![2u32; 8];
        let scalars = vec![1u32, 0, 0, 0, 0, 0, 0, 0];
        let r1 = ctx.batch_sm2_scalar_mul(&scalars, &gx, &gy).expect("SM2");
        let r2 = ctx.batch_sm9_scalar_mul(&scalars, &gx, &gy).expect("SM9");
        assert_eq!(r1.2, r2.2, "SM2/SM9 共享池结果结构一致");
    }
}
