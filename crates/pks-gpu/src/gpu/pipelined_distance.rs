/// GPU 双缓冲流水线 L2 距离计算
///
/// 将大批量向量按 chunk 切分后在两个命令缓冲区之间轮转，
/// 复用同一 query buffer，通过重叠 compute/transfer 隐藏延迟。
/// 注意：N 个 chunk 的 buffer 同时驻留（trailing drain 才释放），
/// 因此**不降低**显存峰值——流水线目的是延迟隐藏而非内存优化。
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

// 🟠-18.146: RAII guard 确保 pipelined_distance 错误路径不泄漏 Vulkan 资源。
// 自包含实现创建的 fences/cmd_bufs/tmp_desc_pool/query_buf/chunk_bufs
// 在成功路径显式消费，在错误路径由 Drop 自动清理。
#[cfg(feature = "gpu")]
struct PipelinedResourceGuard<'a> {
    device: &'a ash::Device,
    command_pool: vk::CommandPool,
    fences: [vk::Fence; 2],
    cmd_bufs: Vec<vk::CommandBuffer>,
    tmp_desc_pool: vk::DescriptorPool,
    query_buf: vk::Buffer,
    chunk_bufs: Vec<Option<ChunkBufs>>,
}

#[cfg(feature = "gpu")]
impl<'a> Drop for PipelinedResourceGuard<'a> {
    fn drop(&mut self) {
        // SAFETY: Drop 仅清理本 guard 拥有的 Vulkan 对象（chunk buffers/query_buf/desc_pool/cmd_bufs/fences）；成功路径已将对应 handle 置 null 使这些分支跳过，与显式销毁互斥，无重复释放；device 存活期。
        unsafe {
            // 销毁未消耗的 chunk buffers
            for cbs in self.chunk_bufs.iter_mut().flatten() {
                self.device.destroy_buffer(cbs.data_buf, None);
                self.device.destroy_buffer(cbs.dist_buf, None);
            }
            // query_buf 在成功路径已 destroy_buffer，错误路径需清理
            if self.query_buf != vk::Buffer::null() {
                self.device.destroy_buffer(self.query_buf, None);
            }
            // descriptor pool 隐式释放所有 descriptor sets
            if self.tmp_desc_pool != vk::DescriptorPool::null() {
                self.device
                    .destroy_descriptor_pool(self.tmp_desc_pool, None);
            }
            if !self.cmd_bufs.is_empty() {
                self.device
                    .free_command_buffers(self.command_pool, &self.cmd_bufs);
            }
            for &f in &self.fences {
                if f != vk::Fence::null() {
                    self.device.destroy_fence(f, None);
                }
            }
        }
    }
}

#[cfg(feature = "gpu")]
// =============================================================================
// SAFETY 注释
// =============================================================================
// Vulkan compute shader 调度：queue 提交后需等待 semaphore 信号量才能读取结果，资源生命周期由 device 统一管理
// =============================================================================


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
        // BUG-15 GPU 面补齐（2026-10-13）：未对齐拒——与 batch_distance_l2/
        // CPU 路径的"未对齐拒"语义对齐（残行混算防护）。
        if !data.len().is_multiple_of(dim) {
            return Err(format!(
                "batch_distance_l2_pipelined: data length {} not a multiple of dim {}",
                data.len(),
                dim
            ));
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
            // SAFETY: device 合法；fence_info 含 SIGNALED 初始标志，创建 fence 句柄。
            unsafe { self.device.create_fence(&fence_info, None) }
                .map_err(|e| format!("create fence 0: {}", e))?,
            // SAFETY: device 合法；fence_info 含 SIGNALED 初始标志，创建 fence 句柄。
            unsafe { self.device.create_fence(&fence_info, None) }
                .map_err(|e| format!("create fence 1: {}", e))?,
        ];

        // 自包含：分配双 command buffer
        let cb_alloc = vk::CommandBufferAllocateInfo::default()
            .command_pool(self.command_pool)
            .level(vk::CommandBufferLevel::PRIMARY)
            .command_buffer_count(2);
        // SAFETY: device 合法；cb_alloc 引用已创建的 command_pool，分配 2 个 PRIMARY 命令缓冲，cmd_bufs_vec[0]/[1] 必然存在。
        let cmd_bufs_vec = unsafe { self.device.allocate_command_buffers(&cb_alloc) }
            .map_err(|e| format!("alloc cmd bufs: {}", e))?;
        let _cmd_bufs = [cmd_bufs_vec[0], cmd_bufs_vec[1]];

        // 临时 descriptor pool
        let tmp_desc_pool = {
            let pool_sizes = [vk::DescriptorPoolSize::default()
                .descriptor_count((num_chunks * 3) as u32)
                .ty(vk::DescriptorType::STORAGE_BUFFER)];
            let info = vk::DescriptorPoolCreateInfo::default()
                .pool_sizes(&pool_sizes)
                .max_sets(num_chunks as u32);
            // SAFETY: device 合法；info 含合法 pool_sizes（num_chunks*3）与 max_sets（num_chunks），创建临时 descriptor pool。
            unsafe { self.device.create_descriptor_pool(&info, None) }
                .map_err(|e| format!("temp desc pool: {}", e))?
        };

        // 预分配所有 descriptor set
        let descriptor_sets = {
            let layouts = vec![self.descriptor_set_layout; num_chunks];
            let alloc_info = vk::DescriptorSetAllocateInfo::default()
                .descriptor_pool(tmp_desc_pool)
                .set_layouts(&layouts);
            // SAFETY: device 合法；alloc_info 引用刚创建的 tmp_desc_pool 与 num_chunks 个 layout；分配 num_chunks 个 set，ds[0..] 必然存在。
            unsafe { self.device.allocate_descriptor_sets(&alloc_info) }
                .map_err(|e| format!("alloc desc sets: {}", e))?
        };

        let query_bytes = (query.len() * 4) as u64;
        let query_buf = self.create_buffer(query_bytes, vk::BufferUsageFlags::STORAGE_BUFFER)?;
        self.upload_buffer(query_buf, query)?;

        let _chunk_bufs: Vec<Option<ChunkBufs>> = Vec::with_capacity(num_chunks);
        let mut results: Vec<Vec<f32>> = vec![Vec::new(); num_chunks];

        // 🟠-18.146: RAII guard 确保任意 early-return（? 运算符）不泄漏 Vulkan 资源。
        // 成功路径在排空流水线后显式消费 chunk_bufs/query_buf，Drop 见空跑。
        let mut guard = PipelinedResourceGuard {
            device: &self.device,
            command_pool: self.command_pool,
            fences,
            cmd_bufs: cmd_bufs_vec,
            tmp_desc_pool,
            query_buf: vk::Buffer::null(),
            chunk_bufs: Vec::with_capacity(num_chunks),
        };

        for (chunk_idx, desc_set) in descriptor_sets.iter().enumerate().take(num_chunks) {
            let slot = chunk_idx % 2;

            if chunk_idx >= 2 {
                self.wait_distance_slot(slot, &guard.fences)?;
            }

            let chunk_buf = self.submit_distance_chunk(DistanceChunkJob {
                query_bytes,
                chunk_idx,
                chunk_vecs,
                dim,
                data,
                query_buf,
                desc_set: *desc_set,
                cmd_buf: guard.cmd_bufs[slot],
                fence: guard.fences[slot],
            })?;
            guard.chunk_bufs.push(Some(chunk_buf));
        }

        // 排空流水线
        // chunk_idx 同时索引 chunk_bufs/results 两集合并派生双缓冲 slot，enumerate 改写无收益
        #[allow(clippy::needless_range_loop)]
        for chunk_idx in 0..num_chunks {
            let slot = chunk_idx % 2;
            self.wait_distance_slot(slot, &guard.fences)?;
            if let Some(cbs) = guard.chunk_bufs[chunk_idx].take() {
                // download_buffer 已修复：检测到 dist_buf 已 bind memory 时直接 map，不再重复 bind
                let result = self.download_buffer(cbs.dist_buf, cbs.count)?;
                results[chunk_idx] = result;
                self.destroy_buffer(cbs.data_buf);
                self.destroy_buffer(cbs.dist_buf);
            }
        }

        self.destroy_buffer(query_buf);
        guard.query_buf = vk::Buffer::null(); // 成功路径已消费，Drop 跳过

        // 清理自包含资源（desc_pool 隐式释放所有 descriptor sets）
        // SAFETY: device 存活期；tmp_desc_pool/cmd_bufs/fences 均为本函数自包含创建、且成功路径已显式消费置 null 避免重复释放。
        unsafe {
            self.device.destroy_descriptor_pool(tmp_desc_pool, None);
            self.device
                .free_command_buffers(self.command_pool, &guard.cmd_bufs);
            for &f in &guard.fences {
                self.device.destroy_fence(f, None);
            }
        }
        guard.tmp_desc_pool = vk::DescriptorPool::null();
        guard.cmd_bufs.clear();
        guard.fences = [vk::Fence::null(), vk::Fence::null()];

        Ok(results.into_iter().flatten().collect())
    }

    fn wait_distance_slot(&self, slot: usize, fences: &[vk::Fence; 2]) -> Result<(), String> {
        // SAFETY: fences[slot] 为合法 vk::Fence；有限 5s 超时避免 GPU hang 永久阻塞。
        unsafe {
            // 🟠-18.144: 原实现用 u64::MAX 无限超时，GPU hang/TDR 会永久冻结整个进程。
            // 对齐 buffer_ops.rs BUG-GPU-01 修复：改为 5 秒有限超时。
            self.device
                .wait_for_fences(&[fences[slot]], true, 5_000_000_000)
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
        // SAFETY: cmd_buf 为本 ctx 拥有的合法命令缓冲（未并发录制）；pipeline/desc_set/push 均有效，push 字节数匹配 pipeline_layout 的 push constant 范围；录制顺序符合 Vulkan 规则。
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
        // SAFETY: fence 与 cmd_buf 合法；reset_fences→queue_submit 顺序使用，单次提交无并发竞争。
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
        // SAFETY: writes 中各 WriteDescriptorSet 指向合法 descriptor set 与已 bind 内存的 buffer（query/data/dist 容量已校验）；dst_binding 在 layout 范围内，更新无副作用。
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

#[cfg(test)]
mod coverage_tests {
    use super::*;

    /// 本机有 Vulkan 设备：GpuContext 必须构造成功（设备探测前置事实）
    #[test]
    fn gpu_context_available_on_host() {
        let ctx = GpuContext::new().expect("本机应有 Vulkan 设备");
        let _ = ctx; // 字段私有，构造成功即事实
    }

    /// dim=0 前置校验（真设备上下文）：进 Vulkan 前 drag 死零维请求
    #[test]
    fn pipelined_distance_dim_zero_rejected() {
        let ctx = GpuContext::new().expect("Vulkan 设备");
        let r = ctx.batch_distance_l2_pipelined(&[1.0], &[1.0, 2.0], 0, 8);
        let e = r.expect_err("dim=0 必须前置拒绝");
        assert!(e.contains("dim must be > 0"), "错误语义: {e}");
    }

    /// 空数据集：total_count==0 快路径直接返回空 vec（不进 GPU 管线）
    #[test]
    fn pipelined_distance_empty_data_returns_empty() {
        let ctx = GpuContext::new().expect("Vulkan 设备");
        let r = ctx
            .batch_distance_l2_pipelined(&[1.0, 0.0, 0.0], &[], 3, 8)
            .expect("空数据应 Ok");
        assert!(r.is_empty(), "空数据集返回空结果");
    }

    /// L2 数值正确性：GPU 结果与 CPU 对拍（单 chunk，10 向量 dim=4）
    #[test]
    fn pipelined_distance_matches_cpu_single_chunk() {
        let ctx = GpuContext::new().expect("Vulkan 设备");
        let dim = 4usize;
        let query = [1.0f32, 2.0, 3.0, 4.0];
        // 10 个数据向量（含与 query 相同的向量 → 距离 0）
        let mut data = Vec::new();
        for i in 0..10i32 {
            for d in 0..dim {
                data.push((i * (d as i32 + 1)) as f32 % 7.0);
            }
        }
        data[0..dim].copy_from_slice(&query); // 首向量 = query → 0 距离

        let gpu = ctx
            .batch_distance_l2_pipelined(&query, &data, dim, 8)
            .expect("真设备计算应 Ok");
        assert_eq!(gpu.len(), 10, "结果向量数 = total_count");

        for (i, g) in gpu.iter().enumerate() {
            let cpu: f32 = query
                .iter()
                .zip(&data[i * dim..(i + 1) * dim])
                .map(|(q, d)| (q - d).powi(2))
                .sum::<f32>()
                .sqrt();
            assert!(
                (g - cpu).abs() < 1e-3,
                "向量 {i}: GPU={g} CPU={cpu} 偏差超阈"
            );
        }
        assert!(gpu[0].abs() < 1e-6, "首向量=query 距离应为 0");
    }

    /// 多 chunk 流水线：chunk_size 小于总量时跨 chunk 结果拼接正确
    #[test]
    fn pipelined_distance_multi_chunk_concat() {
        let ctx = GpuContext::new().expect("Vulkan 设备");
        let dim = 2usize;
        let query = [0.0f32, 0.0];
        // 10 向量，chunk_size=3 → 4 chunks（3+3+3+1），验证双缓冲槽复用
        let data: Vec<f32> = (0..10).flat_map(|i| [i as f32, i as f32]).collect();
        let gpu = ctx
            .batch_distance_l2_pipelined(&query, &data, dim, 3)
            .expect("多 chunk 应 Ok");
        assert_eq!(gpu.len(), 10);
        for (i, g) in gpu.iter().enumerate() {
            let f = i as f32;
            let cpu = (f * f + f * f).sqrt();
            assert!((g - cpu).abs() < 1e-3, "向量 {i}: GPU={g} CPU={cpu}");
        }
    }

    /// 未对齐拒语义（2026-10-14 改写）：data.len() 非 dim 整数倍 → Err。
    ///
    /// 旧测试锁定"截断丢弃尾部"（total_count 向下取整）——与 public 面矛盾：
    /// 生产唯一入口 public_api::batch_distance 的 CPU 版与 BUG-15 边界矩阵
    /// 测试（boundary_matrix"未对齐拒"）都是拒收语义，同一输入两路径异果
    /// 即语义分叉（夜巡 GPU 机器连红 3 晚的根因）。pipelined/chunked 无
    /// 生产调用方，旧"截断"行为无人消费——本测试改锚 Err 语义，与
    /// batch_distance_l2/cosine/chunked 四入口守卫（a81bfaab4）对齐。
    #[test]
    fn pipelined_distance_truncates_partial_tail_vector() {
        let ctx = GpuContext::new().expect("Vulkan 设备");
        let dim = 3usize;
        let query = [1.0f32, 1.0, 1.0];
        // 2 个完整向量（6 元素）+ 2 个孤儿元素 → 未对齐，应 Err
        let data = vec![0.0, 0.0, 0.0, 1.0, 1.0, 1.0, 9.9, 9.9];
        let err = ctx
            .batch_distance_l2_pipelined(&query, &data, dim, 8)
            .expect_err("未对齐输入应 Err（未对齐拒语义，2026-10-14 起）");
        assert!(
            err.contains("not a multiple"),
            "Err 文案应指明未对齐：{err}"
        );
    }
}
