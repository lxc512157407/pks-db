/// GPU 双缓冲流水线 L2 距离计算
///
/// 将大批量向量按 chunk 切分后在两个命令缓冲区之间轮转，
/// 复用同一 query buffer，降低显存峰值并减少同步等待。
use super::types::GpuContext;

#[cfg(feature = "gpu")]
use ash::vk;

#[cfg(feature = "gpu")]
struct ChunkBufs {
    data_buf: vk::Buffer,
    dist_buf: vk::Buffer,
    count: usize,
}

/// 描述符绑定的 buffer 参数（buffer 句柄 + 字节数）。
/// 用于避免 `update_distance_descriptor` 超过铁律 3 的 7 参数上限。
#[cfg(feature = "gpu")]
struct BufferArg {
    buf: vk::Buffer,
    bytes: u64,
}

#[cfg(feature = "gpu")]
impl GpuContext {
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
        if dim == 0 {
            return Err("batch_distance_l2_pipelined: dim must be > 0".to_string());
        }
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

        let query_bytes = (query.len() * 4) as u64;
        let query_buf = self.create_buffer(query_bytes, vk::BufferUsageFlags::STORAGE_BUFFER)?;
        self.upload_buffer(query_buf, query)?;

        let mut chunk_bufs: Vec<Option<ChunkBufs>> = Vec::with_capacity(num_chunks);
        let mut results: Vec<Vec<f32>> = vec![Vec::new(); num_chunks];

        for (chunk_idx, desc_set) in descriptor_sets.iter().enumerate().take(num_chunks) {
            let slot = chunk_idx % 2;

            if chunk_idx >= 2 {
                self.wait_distance_slot(slot, &fences)?;
            }

            let chunk_buf = self.submit_distance_chunk(DistanceChunkJob {
                query_bytes,
                chunk_idx,
                chunk_vecs,
                dim,
                data,
                query_buf,
                desc_set: *desc_set,
                cmd_buf: cmd_bufs[slot],
                fence: fences[slot],
            })?;
            chunk_bufs.push(Some(chunk_buf));
        }

        // 排空流水线
        for chunk_idx in 0..num_chunks {
            let slot = chunk_idx % 2;
            self.wait_distance_slot(slot, &fences)?;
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
            self.device
                .free_command_buffers(self.command_pool, &cmd_bufs_vec);
            for &f in &fences {
                self.device.destroy_fence(f, None);
            }
        }

        Ok(results.into_iter().flatten().collect())
    }

    fn wait_distance_slot(&self, slot: usize, fences: &[vk::Fence; 2]) -> Result<(), String> {
        unsafe {
            self.device
                .wait_for_fences(&[fences[slot]], true, u64::MAX)
                .map_err(|e| format!("wait fence[{}]: {}", slot, e))
        }
    }

    fn submit_distance_chunk(&self, job: DistanceChunkJob) -> Result<ChunkBufs, String> {
        let start = job.chunk_idx * job.chunk_vecs * job.dim;
        let end = ((job.chunk_idx + 1) * job.chunk_vecs * job.dim).min(job.data.len());
        let chunk_data = &job.data[start..end];
        let chunk_count = chunk_data.len() / job.dim;

        let data_bytes = (chunk_data.len() * 4) as u64;
        let dist_bytes = (chunk_count * 4) as u64;
        let data_buf = self.create_buffer(data_bytes, vk::BufferUsageFlags::STORAGE_BUFFER)?;
        let dist_buf = self.create_buffer(
            dist_bytes,
            vk::BufferUsageFlags::STORAGE_BUFFER | vk::BufferUsageFlags::TRANSFER_SRC,
        )?;

        self.upload_buffer(data_buf, chunk_data)?;
        // GPU 写 dist_buf 前必须先完成 memory bind，避免 device lost。
        self.bind_buffer_memory_default(dist_buf)?;

        self.update_distance_descriptor(
            job.desc_set,
            BufferArg {
                buf: job.query_buf,
                bytes: job.query_bytes,
            },
            BufferArg {
                buf: data_buf,
                bytes: data_bytes,
            },
            BufferArg {
                buf: dist_buf,
                bytes: dist_bytes,
            },
        );
        let push = [
            (job.dim as u32).to_le_bytes(),
            (chunk_count as u32).to_le_bytes(),
        ]
        .concat();
        let wg = (chunk_count as u32).div_ceil(256);
        self.record_distance_slot(job.cmd_buf, job.desc_set, &push, wg)?;
        self.submit_distance_slot(job.fence, job.cmd_buf)?;

        Ok(ChunkBufs {
            data_buf,
            dist_buf,
            count: chunk_count,
        })
    }

    fn record_distance_slot(
        &self,
        cmd_buf: vk::CommandBuffer,
        desc_set: vk::DescriptorSet,
        push: &[u8],
        wg: u32,
    ) -> Result<(), String> {
        unsafe {
            self.device
                .reset_command_buffer(cmd_buf, vk::CommandBufferResetFlags::RELEASE_RESOURCES)
                .map_err(|e| format!("reset command buffer: {}", e))?;
            self.device
                .begin_command_buffer(
                    cmd_buf,
                    &vk::CommandBufferBeginInfo::default()
                        .flags(vk::CommandBufferUsageFlags::ONE_TIME_SUBMIT),
                )
                .map_err(|e| format!("begin command buffer: {}", e))?;
            self.device
                .cmd_bind_pipeline(cmd_buf, vk::PipelineBindPoint::COMPUTE, self.pipeline);
            self.device.cmd_bind_descriptor_sets(
                cmd_buf,
                vk::PipelineBindPoint::COMPUTE,
                self.pipeline_layout,
                0,
                &[desc_set],
                &[],
            );
            self.device.cmd_push_constants(
                cmd_buf,
                self.pipeline_layout,
                vk::ShaderStageFlags::COMPUTE,
                0,
                push,
            );
            self.device.cmd_dispatch(cmd_buf, wg, 1, 1);
            let barrier = vk::MemoryBarrier::default()
                .src_access_mask(vk::AccessFlags::SHADER_WRITE)
                .dst_access_mask(vk::AccessFlags::TRANSFER_READ);
            self.device.cmd_pipeline_barrier(
                cmd_buf,
                vk::PipelineStageFlags::COMPUTE_SHADER,
                vk::PipelineStageFlags::TRANSFER,
                vk::DependencyFlags::empty(),
                &[barrier],
                &[],
                &[],
            );
            self.device
                .end_command_buffer(cmd_buf)
                .map_err(|e| format!("end command buffer: {}", e))
        }
    }

    fn submit_distance_slot(
        &self,
        fence: vk::Fence,
        cmd_buf: vk::CommandBuffer,
    ) -> Result<(), String> {
        unsafe {
            self.device
                .reset_fences(&[fence])
                .map_err(|e| format!("reset fence: {}", e))?;
            let si = vk::SubmitInfo::default().command_buffers(std::slice::from_ref(&cmd_buf));
            self.device
                .queue_submit(self.queue, &[si], fence)
                .map_err(|e| format!("submit distance slot: {}", e))
        }
    }

    fn update_distance_descriptor(
        &self,
        desc_set: vk::DescriptorSet,
        query: BufferArg,
        data: BufferArg,
        dist: BufferArg,
    ) {
        let infos = [
            vk::DescriptorBufferInfo::default()
                .buffer(query.buf)
                .offset(0)
                .range(query.bytes),
            vk::DescriptorBufferInfo::default()
                .buffer(data.buf)
                .offset(0)
                .range(data.bytes),
            vk::DescriptorBufferInfo::default()
                .buffer(dist.buf)
                .offset(0)
                .range(dist.bytes),
        ];
        let writes: Vec<_> = (0..3)
            .map(|i| {
                vk::WriteDescriptorSet::default()
                    .dst_set(desc_set)
                    .dst_binding(i as u32)
                    .descriptor_type(vk::DescriptorType::STORAGE_BUFFER)
                    .buffer_info(std::slice::from_ref(&infos[i]))
            })
            .collect();
        unsafe {
            self.device.update_descriptor_sets(&writes, &[]);
        }
    }
}

#[cfg(feature = "gpu")]
struct DistanceChunkJob<'a> {
    query_bytes: u64,
    chunk_idx: usize,
    chunk_vecs: usize,
    dim: usize,
    data: &'a [f32],
    query_buf: vk::Buffer,
    desc_set: vk::DescriptorSet,
    cmd_buf: vk::CommandBuffer,
    fence: vk::Fence,
}
