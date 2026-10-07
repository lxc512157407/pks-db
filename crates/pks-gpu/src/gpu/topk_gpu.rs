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
        // SAFETY: self.topk_desc_pool 为合法 descriptor pool；reset 清空后由后续 write 重新填充。
        unsafe {
            self.device
                .reset_descriptor_pool(self.topk_desc_pool, vk::DescriptorPoolResetFlags::empty())
        }
        .map_err(|e| format!("Failed to reset descriptor pool: {}", e))?;
        let ds_alloc = vk::DescriptorSetAllocateInfo::default()
            .descriptor_pool(self.topk_desc_pool)
            .set_layouts(std::slice::from_ref(&self.topk_descriptor_set_layout));
        // SAFETY: self.topk_desc_pool 与 ds_alloc.set_layouts（topk_descriptor_set_layout）合法；分配 1 个描述符集，ds[0] 必然存在。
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
        // SAFETY: writes 中每个 WriteDescriptorSet 指向合法 descriptor set 与已 bind 内存的 buffer（v/i/ti/tv 容量已校验）；dst_binding 在 layout 范围内，更新无副作用。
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
        // A-62：分配与 values 一致用 n*4（§11.58 起索引 u32 直传，精确至 2^32-1）。
        let indices_bytes = (n * 4) as u64;
        // 工作组数 = ceil(n/256)，每组写 k 槽；须与 dispatch 的 wg 一致。
        // §11.57 修复：原 (n/256+1) 在 n 恰为 256 倍数时多算一组（下载 n%256==0
        // 时多 k 槽未初始化垃圾），且 n>256 非整除时又少算（下载数少于写入数）。
        let wg_count = n.div_ceil(256);
        let topk_idx_bytes = (wg_count * k_clamped * 4) as u64;
        let topk_val_bytes = (wg_count * k_clamped * 4) as u64;
        let storage = vk::BufferUsageFlags::STORAGE_BUFFER;
        let transfer = vk::BufferUsageFlags::TRANSFER_SRC;
        let v_buf = self.create_buffer(values_bytes, storage)?;
        let i_buf = self.create_buffer(indices_bytes, storage)?;
        let ti_buf = self.create_buffer(topk_idx_bytes, storage | transfer)?;
        let tv_buf = self.create_buffer(topk_val_bytes, storage | transfer)?;
        Ok((v_buf, i_buf, ti_buf, tv_buf, topk_idx_bytes, topk_val_bytes))
    }

    /// 上传 TOP-K 输入数据
    ///
    /// §11.58 根因修复：索引原以 f32 编码上传（A-62），n > 2^24（f32 整数
    /// 精确表示上限）后索引失真——shader 侧 Indices binding 同步改 uint，
    /// u32 直传精确至 2^32-1，显存占用不变（n*4）。
    fn upload_topk_inputs(
        &self,
        values_buf: vk::Buffer,
        values: &[f32],
        indices_buf: vk::Buffer,
        n: usize,
    ) -> Result<(), String> {
        self.upload_buffer(values_buf, values)?;
        let indices_data: Vec<u32> = (0..n as u32).collect();
        self.upload_buffer_u32(indices_buf, &indices_data)
    }

    /// GPU TOP-K 选择（返回最小的 k 个元素的索引和值）
    ///
    /// 已接线：`public_api::topk_min_k` → `svfusion::engine::merge_results`
    /// （§11.58，`allow(dead_code)` 移除）。
    ///
    /// 边界契约：
    /// - `k` 上限 256：双调排序在单 workgroup 256 槽内完成，`lid < pc.k`
    ///   只写前 min(k,256) 槽——k>256 时槽 256..k 为未初始化显存（§11.53
    ///   复盘复盘确认的静默错），显式拒绝，调用方分块或降 k。
    /// - `n` 上限 2^32-1：索引 u32 直传（§11.58 根因修复，原 f32 编码在
    ///   n>2^24 后失真）——工程实际上限只剩显存容量。
    pub fn topk(&self, values: &[f32], k: usize) -> Result<(Vec<usize>, Vec<f32>), String> {
        let n = values.len();
        if n == 0 || k == 0 {
            return Ok((vec![], vec![]));
        }
        let k_clamped = k.min(n);
        if k_clamped > 256 {
            // pks-gpu 铁律：不依赖任何 pks-* crate（Cargo.toml 头注），无法接
            // i18n 目录——按 i18n 政策"英文源码"侧处理，zh 本地化留待铁律变更。
            return Err(format!(
                "topk: k={k_clamped} exceeds single-workgroup bitonic sort capacity 256 — chunk the selection or lower k"
            ));
        }
        self.wait_fence()?;
        let (v_buf, i_buf, ti_buf, tv_buf, ti_bytes, tv_bytes) =
            self.create_topk_buffers(n, k_clamped)?;
        self.upload_topk_inputs(v_buf, values, i_buf, n)?;
        // 为输出 buffer 绑定内存（GPU 写入前必须 bind）
        self.bind_buffer_memory_default(ti_buf)?;
        self.bind_buffer_memory_default(tv_buf)?;
        // A-62：descriptor range 与 indices buffer 实际大小（n*4）保持一致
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
        // 与 create_topk_buffers / dispatch 同口径：ceil(n/256) 组 × k 槽
        let topk_count = n.div_ceil(256) * k_clamped;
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

    /// k>256：显式拒绝（双调排序单 workgroup 容量边界，§11.58 硬化）
    #[test]
    fn topk_k_over_256_rejected() {
        let ctx = GpuContext::new().expect("Vulkan 设备");
        let values: Vec<f32> = (0..300).map(|i| i as f32).collect();
        let err = ctx.topk(&values, 280).expect_err("k=280 > 256 必须显式拒绝");
        assert!(err.contains("256"), "错误语义含容量说明: {err}");
        // k 恰等于 256：边界内放行
        let values256: Vec<f32> = (0..256).map(|i| (255 - i) as f32).collect();
        let (idx, vals) = ctx.topk(&values256, 256).expect("k=256 边界放行");
        assert_eq!(vals[0], 0.0);
        assert_eq!(idx[0], 255);
    }

    /// 空输入 / k=0 快路径
    #[test]
    fn topk_empty_inputs() {
        let ctx = GpuContext::new().expect("Vulkan 设备");
        let (idx, vals) = ctx.topk(&[], 5).expect("空 values");
        assert!(idx.is_empty() && vals.is_empty());
        let (idx2, vals2) = ctx.topk(&[1.0, 2.0], 0).expect("k=0");
        assert!(idx2.is_empty() && vals2.is_empty());
    }

    /// 精确断言（§11.57 kernel 修复后解锁）：最小 k 个的值与索引配对
    #[test]
    fn topk_returns_smallest_k_exact() {
        let ctx = GpuContext::new().expect("Vulkan 设备");
        let values: Vec<f32> = vec![5.0, 1.0, 9.0, 3.0, 7.0, 2.0];
        let (idx, vals) = ctx.topk(&values, 3).expect("GPU topk");
        assert_eq!(vals, vec![1.0, 2.0, 3.0], "最小三个升序");
        assert_eq!(idx, vec![1, 5, 3], "索引与值配对");
    }

    /// CPU 基准对拍（随机 600 元素跨多 workgroup，含重复值）
    #[test]
    fn topk_matches_cpu_baseline() {
        let ctx = GpuContext::new().expect("Vulkan 设备");
        // 确定性伪随机（LCG），值域 0..1000 有重复
        let mut seed = 0x2F6E2B1u64;
        let values: Vec<f32> = (0..600)
            .map(|_| {
                seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
                ((seed >> 33) % 1000) as f32
            })
            .collect();
        let k = 8;
        let (gpu_idx, gpu_vals) = ctx.topk(&values, k).expect("GPU topk");
        // CPU 基准：值-索引对排序取前 k
        let mut cpu: Vec<(f32, usize)> =
            values.iter().cloned().enumerate().map(|(i, v)| (v, i)).collect();
        cpu.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap().then(a.1.cmp(&b.1)));
        cpu.truncate(k);
        let cpu_vals: Vec<f32> = cpu.iter().map(|(v, _)| *v).collect();
        let cpu_idx: Vec<usize> = cpu.iter().map(|(_, i)| *i).collect();
        assert_eq!(gpu_vals, cpu_vals, "值序列与 CPU 一致");
        assert_eq!(gpu_idx, cpu_idx, "索引序列与 CPU 一致（含重复值 tie-break）");
    }

    /// k 超过 n：截断到 n（精确断言）
    #[test]
    fn topk_k_exceeds_n_clamps() {
        let ctx = GpuContext::new().expect("Vulkan 设备");
        let values: Vec<f32> = vec![4.0, 2.0, 6.0];
        let (idx, vals) = ctx.topk(&values, 10).expect("k>n");
        assert_eq!(vals, vec![2.0, 4.0, 6.0], "全量升序");
        assert_eq!(idx, vec![1, 0, 2]);
    }

    /// 多 workgroup 合并：600 元素（3 WG）精确最小 5 个
    #[test]
    fn topk_multi_workgroup_merge_exact() {
        let ctx = GpuContext::new().expect("Vulkan 设备");
        let values: Vec<f32> = (0..600).map(|i| (i * 7 % 1000) as f32).rev().collect();
        let (idx, vals) = ctx.topk(&values, 5).expect("600 元素跨 WG");
        // values[j] = ((599-j)*7)%1000：最小 5 值 0,1,2,3,4（7k 模 1000 的环绕）
        assert_eq!(vals, vec![0.0, 1.0, 2.0, 3.0, 4.0]);
        // 值 v=7k mod 1000 的位置 j 满足 (599-j)*7 ≡ v (mod 1000)
        let expect_idx: Vec<usize> = [0usize, 1, 2, 3, 4]
            .iter()
            .map(|&v| 599 - ((v * 143) % 1000)) // 7⁻¹ mod 1000 = 143
            .collect();
        assert_eq!(idx, expect_idx);
    }

    /// 256 倍数边界：n=512 恰 2 WG（原 bug 在此下载 3k 垃圾槽）
    #[test]
    fn topk_exact_256_multiple_boundary() {
        let ctx = GpuContext::new().expect("Vulkan 设备");
        let values: Vec<f32> = (0..512).map(|i| (i * 31 % 997) as f32).collect();
        let (idx, vals) = ctx.topk(&values, 6).expect("512 恰 2 WG");
        let mut cpu: Vec<(f32, usize)> =
            values.iter().cloned().enumerate().map(|(i, v)| (v, i)).collect();
        cpu.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap().then(a.1.cmp(&b.1)));
        cpu.truncate(6);
        assert_eq!(vals, cpu.iter().map(|(v, _)| *v).collect::<Vec<_>>());
        assert_eq!(idx, cpu.iter().map(|(_, i)| *i).collect::<Vec<_>>());
    }

    /// 负数与重复值：全 -1 时任意 3 个（值全同，索引升序 tie-break）
    #[test]
    fn topk_negatives_and_all_equal() {
        let ctx = GpuContext::new().expect("Vulkan 设备");
        let values: Vec<f32> = vec![-5.0, -1.0, -9.0, -1.0, -3.0, -1.0];
        let (idx, vals) = ctx.topk(&values, 3).expect("负数域");
        assert_eq!(vals, vec![-9.0, -5.0, -3.0]);
        assert_eq!(idx, vec![2, 0, 4]);
        // 全等值：返回任意 3 个索引，值必须全等
        let same = vec![7.0f32; 300];
        let (idx2, vals2) = ctx.topk(&same, 3).expect("全等");
        assert!(vals2.iter().all(|&v| v == 7.0));
        assert!(idx2.iter().all(|&i| i < 300));
    }
}
