/// GPU 批量 L2/余弦距离计算
///
/// 实现说明：批量上传 + 同步计算
/// - `batch_distance_l2`: 一次性整体上传 + submit_and_wait（适合中等数据集）
/// - `batch_distance_l2_chunked`: 分块上传 + 逐块计算（适合大向量集，降低显存峰值）
///
/// 参考 FlashANNS (SIGMOD 2026) 的分块加载 + 流水线重叠思想，
/// 流水线重叠（upload[i] || compute[i-1]）见 DualBufferPipeline。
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
        // 修复 device lost：dist_buf 必须在 GPU 写入前 bind memory
        self.bind_buffer_memory_default(dist_buf)?;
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
        // 修复 device lost：dist_buf 必须在 GPU 写入前 bind memory
        self.bind_buffer_memory_default(dist_buf)?;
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

    /// GPU 分块 L2 距离计算（降低显存峰值）
    ///
    /// 将 data 按 `chunk_size` 个向量一组拆分，逐块调用 `batch_distance_l2`。
    /// 适合 >100K 向量的场景，避免一次性整体上传导致显存不足。
    ///
    /// 当前为同步逐块执行；upload/compute 流水线重叠见 `DualBufferPipeline`。
    pub fn batch_distance_l2_chunked(
        &self,
        query: &[f32],
        data: &[f32],
        dim: usize,
        chunk_size: usize,
    ) -> Result<Vec<f32>, String> {
        let total_count = data.len() / dim;
        if total_count == 0 {
            return Ok(vec![]);
        }
        let chunk_vecs = chunk_size.max(1);
        let num_chunks = total_count.div_ceil(chunk_vecs);
        // 按最大 100K 向量预分配，避免过大
        let reserve = total_count.min(100_000);
        let mut all_distances = Vec::with_capacity(reserve);

        for chunk_idx in 0..num_chunks {
            let start = chunk_idx * chunk_vecs * dim;
            let end = ((chunk_idx + 1) * chunk_vecs * dim).min(data.len());
            let chunk_data = &data[start..end];
            let chunk_distances = self.batch_distance_l2(query, chunk_data, dim)?;
            all_distances.extend(chunk_distances);
        }
        Ok(all_distances)
    }

    /// 双缓冲流水线 L2 距离计算（P1.5）
    ///
    /// 自包含实现：内部创建双 fence + 双 cmd_buf + 临时 desc_pool，不依赖 struct 字段修改。
    /// 避免 IDE 回滚 struct 字段改动的问题。
    pub fn batch_distance_l2_pipelined(
        &self,
        query: &[f32],
        data: &[f32],
        dim: usize,
        chunk_size: usize,
    ) -> Result<Vec<f32>, String> {
        let total_count = data.len() / dim;
        if total_count == 0 {
            return Ok(vec![]);
        }
        let chunk_vecs = chunk_size.max(1);
        let num_chunks = total_count.div_ceil(chunk_vecs);

        // 自包含：创建双 fence（SIGNALED 初始状态）
        let fence_info = vk::FenceCreateInfo::default().flags(vk::FenceCreateFlags::SIGNALED);
        let fences = [
            unsafe { self.device.create_fence(&fence_info, None) }
                .map_err(|e| format!("create fence 0: {}", e))?,
            unsafe { self.device.create_fence(&fence_info, None) }
                .map_err(|e| format!("create fence 1: {}", e))?,
        ];

        // 自包含：分配双 command buffer
        let cb_alloc = vk::CommandBufferAllocateInfo::default()
            .command_pool(self.command_pool)
            .level(vk::CommandBufferLevel::PRIMARY)
            .command_buffer_count(2);
        let cmd_bufs_vec = unsafe { self.device.allocate_command_buffers(&cb_alloc) }
            .map_err(|e| format!("alloc cmd bufs: {}", e))?;
        let cmd_bufs = [cmd_bufs_vec[0], cmd_bufs_vec[1]];

        // 临时 descriptor pool
        let tmp_desc_pool = {
            let pool_sizes = [vk::DescriptorPoolSize::default()
                .descriptor_count((num_chunks * 3) as u32)
                .ty(vk::DescriptorType::STORAGE_BUFFER)];
            let info = vk::DescriptorPoolCreateInfo::default()
                .pool_sizes(&pool_sizes)
                .max_sets(num_chunks as u32);
            unsafe { self.device.create_descriptor_pool(&info, None) }
                .map_err(|e| format!("temp desc pool: {}", e))?
        };

        // 预分配所有 descriptor set
        let descriptor_sets = {
            let layouts = vec![self.descriptor_set_layout; num_chunks];
            let alloc_info = vk::DescriptorSetAllocateInfo::default()
                .descriptor_pool(tmp_desc_pool)
                .set_layouts(&layouts);
            unsafe { self.device.allocate_descriptor_sets(&alloc_info) }
                .map_err(|e| format!("alloc desc sets: {}", e))?
        };

        // 辅助闭包：等待指定 slot 的 fence
        let wait_slot = |slot: usize| -> Result<(), String> {
            unsafe {
                self.device
                    .wait_for_fences(&[fences[slot]], true, u64::MAX)
                    .map_err(|e| format!("wait fence[{}]: {}", slot, e))
            }
        };

        // 辅助闭包：录制 dispatch 到指定 slot
        let record_slot = |slot: usize,
                           ds: vk::DescriptorSet,
                           push: &[u8],
                           wg: u32|
         -> Result<(), String> {
            let cb = cmd_bufs[slot];
            unsafe {
                self.device
                    .reset_command_buffer(cb, vk::CommandBufferResetFlags::RELEASE_RESOURCES)
                    .map_err(|e| format!("reset cb[{}]: {}", slot, e))?;
                self.device.begin_command_buffer(
                    cb,
                    &vk::CommandBufferBeginInfo::default()
                        .flags(vk::CommandBufferUsageFlags::ONE_TIME_SUBMIT),
                ).map_err(|e| format!("begin cb[{}]: {}", slot, e))?;
                self.device
                    .cmd_bind_pipeline(cb, vk::PipelineBindPoint::COMPUTE, self.pipeline);
                self.device.cmd_bind_descriptor_sets(
                    cb,
                    vk::PipelineBindPoint::COMPUTE,
                    self.pipeline_layout,
                    0,
                    &[ds],
                    &[],
                );
                self.device.cmd_push_constants(
                    cb,
                    self.pipeline_layout,
                    vk::ShaderStageFlags::COMPUTE,
                    0,
                    push,
                );
                self.device.cmd_dispatch(cb, wg, 1, 1);
                let barrier = vk::MemoryBarrier::default()
                    .src_access_mask(vk::AccessFlags::SHADER_WRITE)
                    .dst_access_mask(vk::AccessFlags::TRANSFER_READ);
                self.device.cmd_pipeline_barrier(
                    cb,
                    vk::PipelineStageFlags::COMPUTE_SHADER,
                    vk::PipelineStageFlags::TRANSFER,
                    vk::DependencyFlags::empty(),
                    &[barrier],
                    &[],
                    &[],
                );
                self.device
                    .end_command_buffer(cb)
                    .map_err(|e| format!("end cb[{}]: {}", slot, e))
            }
        };

        // 辅助闭包：提交到指定 slot（不等待）
        let submit_slot = |slot: usize| -> Result<(), String> {
            unsafe {
                self.device
                    .reset_fences(&[fences[slot]])
                    .map_err(|e| format!("reset fence[{}]: {}", slot, e))?;
                let si = vk::SubmitInfo::default()
                    .command_buffers(std::slice::from_ref(&cmd_bufs[slot]));
                self.device
                    .queue_submit(self.queue, &[si], fences[slot])
                    .map_err(|e| format!("submit slot {}: {}", slot, e))
            }
        };

        let query_bytes = (query.len() * 4) as u64;
        let query_buf = self.create_buffer(query_bytes, vk::BufferUsageFlags::STORAGE_BUFFER)?;
        self.upload_buffer(query_buf, query)?;

        struct ChunkBufs {
            data_buf: vk::Buffer,
            dist_buf: vk::Buffer,
            count: usize,
        }
        let mut chunk_bufs: Vec<Option<ChunkBufs>> = Vec::with_capacity(num_chunks);
        let mut results: Vec<Vec<f32>> = vec![Vec::new(); num_chunks];

        for (chunk_idx, desc_set) in descriptor_sets.iter().enumerate().take(num_chunks) {
            let slot = chunk_idx % 2;

            if chunk_idx >= 2 {
                wait_slot(slot)?;
            }

            let start = chunk_idx * chunk_vecs * dim;
            let end = ((chunk_idx + 1) * chunk_vecs * dim).min(data.len());
            let chunk_data = &data[start..end];
            let chunk_count = chunk_data.len() / dim;

            let data_bytes = (chunk_data.len() * 4) as u64;
            let dist_bytes = (chunk_count * 4) as u64;
            let data_buf = self.create_buffer(data_bytes, vk::BufferUsageFlags::STORAGE_BUFFER)?;
            let dist_buf = self.create_buffer(
                dist_bytes,
                vk::BufferUsageFlags::STORAGE_BUFFER | vk::BufferUsageFlags::TRANSFER_SRC,
            )?;

            self.upload_buffer(data_buf, chunk_data)?;

            // 给 dist_buf 分配并 bind memory（GPU 写入前必须完成）
            self.bind_buffer_memory_default(dist_buf)?;

            let infos = [
                vk::DescriptorBufferInfo::default().buffer(query_buf).offset(0).range(query_bytes),
                vk::DescriptorBufferInfo::default().buffer(data_buf).offset(0).range(data_bytes),
                vk::DescriptorBufferInfo::default().buffer(dist_buf).offset(0).range(dist_bytes),
            ];
            let writes: Vec<_> = (0..3)
                .map(|i| {
                    vk::WriteDescriptorSet::default()
                        .dst_set(*desc_set)
                        .dst_binding(i as u32)
                        .descriptor_type(vk::DescriptorType::STORAGE_BUFFER)
                        .buffer_info(std::slice::from_ref(&infos[i]))
                })
                .collect();
            unsafe { self.device.update_descriptor_sets(&writes, &[]); }

            let push = [(dim as u32).to_le_bytes(), (chunk_count as u32).to_le_bytes()].concat();
            let wg = (chunk_count as u32).div_ceil(256);
            record_slot(slot, *desc_set, &push, wg)?;
            submit_slot(slot)?;

            chunk_bufs.push(Some(ChunkBufs { data_buf, dist_buf, count: chunk_count }));
        }

        // 排空流水线
        for chunk_idx in 0..num_chunks {
            let slot = chunk_idx % 2;
            wait_slot(slot)?;
            if let Some(cbs) = chunk_bufs[chunk_idx].take() {
                // download_buffer 已修复：检测到 dist_buf 已 bind memory 时直接 map，不再重复 bind
                let result = self.download_buffer(cbs.dist_buf, cbs.count)?;
                results[chunk_idx] = result;
                self.destroy_buffer(cbs.data_buf);
                self.destroy_buffer(cbs.dist_buf);
            }
        }

        self.destroy_buffer(query_buf);

        // 清理自包含资源
        unsafe {
            self.device.destroy_descriptor_pool(tmp_desc_pool, None);
            self.device.free_command_buffers(self.command_pool, &cmd_bufs_vec);
            for &f in &fences {
                self.device.destroy_fence(f, None);
            }
        }

        Ok(results.into_iter().flatten().collect())
    }
}
