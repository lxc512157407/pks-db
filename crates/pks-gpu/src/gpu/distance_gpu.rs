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
        // SAFETY: desc_pool 为合法 descriptor pool；reset 清空后其内容与布局由后续 write 重新填充。
        unsafe {
            self.device
                .reset_descriptor_pool(desc_pool, vk::DescriptorPoolResetFlags::empty())
        }
        .map_err(|e| format!("Failed to reset descriptor pool: {}", e))?;
        let ds_alloc = vk::DescriptorSetAllocateInfo::default()
            .descriptor_pool(desc_pool)
            .set_layouts(std::slice::from_ref(ds_layout));
        // SAFETY: desc_pool 与 ds_alloc.set_layouts（来自已创建的 descriptor set layout）合法；分配 1 个描述符集，ds[0] 必然存在。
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
        // SAFETY: writes 中每个 WriteDescriptorSet 指向合法 descriptor set 与已 bind 内存的 buffer（buf0..2 容量已校验）；dst_binding 在 layout 范围内，更新无副作用。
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
        if dim == 0 {
            return Err("GPU batch_distance_l2: dim must be > 0".to_string());
        }
        // 🟠-18.147: query.len() < dim 时 GPU shader 会越界读 query_buf。
        if query.len() < dim {
            return Err(format!(
                "GPU batch_distance_l2: query length {} < dim {}",
                query.len(),
                dim
            ));
        }
        // BUG-15 GPU 面补齐（2026-10-13）：data.len() 非 dim 倍数时 count 向下
        // 取整会把残行混算（与 CPU 路径 batch_distance_cpu 的"未对齐拒"语义
        // 分叉——夜巡 GPU 机器上 boundary_matrix 恒红实锤）。回退语义与 dim=0
        // 同构：Err → 调用方回退 CPU 防护版。
        if !data.len().is_multiple_of(dim) {
            return Err(format!(
                "GPU batch_distance_l2: data length {} not a multiple of dim {}",
                data.len(),
                dim
            ));
        }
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
        if dim == 0 {
            return Err("GPU batch_distance_cosine: dim must be > 0".to_string());
        }
        // 🟠-18.147: query.len() < dim 时 GPU shader 会越界读 query_buf。
        if query.len() < dim {
            return Err(format!(
                "GPU batch_distance_cosine: query length {} < dim {}",
                query.len(),
                dim
            ));
        }
        // BUG-15 GPU 面补齐：同 batch_distance_l2（未对齐拒，与 CPU 语义对齐）。
        if !data.len().is_multiple_of(dim) {
            return Err(format!(
                "GPU batch_distance_cosine: data length {} not a multiple of dim {}",
                data.len(),
                dim
            ));
        }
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
        if dim == 0 {
            return Err("batch_distance_l2_chunked: dim must be > 0".to_string());
        }
        // BUG-15 GPU 面补齐：同 batch_distance_l2（未对齐拒，与 CPU 语义对齐）。
        if !data.len().is_multiple_of(dim) {
            return Err(format!(
                "batch_distance_l2_chunked: data length {} not a multiple of dim {}",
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
}

// ────────────────── 覆盖测试（真设备 panic → skip）──────────────────

#[cfg(test)]
mod distance_gpu_tests {
    use super::*;

    /// L2 距离：query=[1,0,0] 与 data=[1,0,0]/[0,1,0]/[0,0,1] → 0/√2/√2
    #[test]
    fn batch_distance_l2_basic() {
        let ctx = match GpuContext::new() {
            Ok(c) => c,
            Err(_) => return, // skip on no GPU
        };
        let query = vec![1.0, 0.0, 0.0];
        let data = vec![
            1.0, 0.0, 0.0, // 距离 0
            0.0, 1.0, 0.0, // 距离 √2
            0.0, 0.0, 1.0, // 距离 √2
        ];
        let result = ctx.batch_distance_l2(&query, &data, 3).expect("GPU L2");
        assert!((result[0] - 0.0).abs() < 0.001);
        assert!((result[1] - 2.0f32.sqrt()).abs() < 0.001);
        assert!((result[2] - 2.0f32.sqrt()).abs() < 0.001);
    }

    /// dim=0 → Err
    #[test]
    fn l2_rejects_zero_dim() {
        let ctx = match GpuContext::new() {
            Ok(c) => c,
            Err(_) => return,
        };
        let err = ctx.batch_distance_l2(&[1.0], &[], 0).expect_err("dim=0 must error");
        assert!(err.contains("dim must be > 0"));
    }

    /// query.len() < dim → Err（🟠-18.147 防护）
    #[test]
    fn l2_rejects_query_shorter_than_dim() {
        let ctx = match GpuContext::new() {
            Ok(c) => c,
            Err(_) => return,
        };
        let err = ctx.batch_distance_l2(&[1.0, 2.0], &[], 4).expect_err("query too short");
        assert!(err.contains("query length 2 < dim 4"));
    }

    /// 余弦距离：query=[1,0] 与 data=[1,0]/[0,1] → 0/1
    #[test]
    fn cosine_basic() {
        let ctx = match GpuContext::new() {
            Ok(c) => c,
            Err(_) => return,
        };
        let query = vec![1.0, 0.0];
        let data = vec![
            1.0, 0.0, // 完全相同 → cos=1 → 距离 0
            0.0, 1.0, // 正交 → cos=0 → 距离 1
        ];
        let result = ctx.batch_distance_cosine(&query, &data, 2).expect("GPU cosine");
        assert!((result[0] - 0.0).abs() < 0.001);
        assert!((result[1] - 1.0).abs() < 0.001);
    }

    /// 分块计算：100 vectors 逐块 30 → 4 chunks → 与整体一致
    #[test]
    fn chunked_matches_non_chunked() {
        let ctx = match GpuContext::new() {
            Ok(c) => c,
            Err(_) => return,
        };
        let dim = 16;
        let count = 100;
        let query = vec![0.5f32; dim];
        let data: Vec<f32> = (0..count).flat_map(|_| (0..dim).map(|j| (j as f32) * 0.1)).collect();
        let single = ctx.batch_distance_l2(&query, &data, dim).expect("single");
        let chunked = ctx.batch_distance_l2_chunked(&query, &data, dim, 30).expect("chunked");
        assert_eq!(single.len(), chunked.len());
        for (a, b) in single.iter().zip(chunked.iter()) {
            assert!((a - b).abs() < 0.001, "chunk {} vs single {}", a, b);
        }
    }
}
