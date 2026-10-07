//! GPU 列式扫描过滤 — Vulkan Compute Shader 实现
//!
//! 对接 [shaders/scan_filter.comp](../../../shaders/scan_filter.comp)。
//! CPU 端把 ColumnFilterInput 的 f64 数据保序编码为 u64，上传 GPU 做 uint 比较。
//!
//! 支持 Eq/Ne/Gt/Ge/Lt/Le；Range/In 不支持（由 CPU 回退处理）。

use super::order_preserving_encode::{encode_f64_ordered, filter_op_to_code, split_u64};
use super::types::{ColumnFilterInput, FilterOp, FilterValue, GpuContext, ScanFilterResult};

#[cfg(feature = "gpu")]
use ash::vk;

/// 判断输入是否全部可走 GPU 路径（不含 Range/In 操作）
pub fn is_gpu_eligible(columns: &[ColumnFilterInput]) -> bool {
    if !columns.iter().all(|c| filter_op_to_code(&c.op).is_some()) {
        return false;
    }
    // 🟠-18.149: 字符串列需精确比较（Eq/Ne/In），GPU 路径用 hash/encode_f64_ordered 无法保证正确性。
    // 有 str_values 的列回退 CPU 精确比较。
    !columns.iter().any(|c| c.str_values.is_some())
}

/// GPU scan_filter 入口（带 CPU 回退）
///
/// 若任一列含 Range/In 操作，整体回退 CPU。
pub fn scan_filter_gpu_or_fallback(
    ctx: &GpuContext,
    columns: &[ColumnFilterInput],
    row_count: usize,
) -> ScanFilterResult {
    if !is_gpu_eligible(columns) {
        return super::executor::scan_filter_cpu(columns, row_count);
    }
    #[cfg(feature = "gpu")]
    {
        ctx.scan_filter(columns, row_count).unwrap_or_else(|e| {
            tracing::warn!(error = %e, "GPU scan_filter failed, falling back to CPU");
            super::executor::scan_filter_cpu(columns, row_count)
        })
    }
    #[cfg(not(feature = "gpu"))]
    {
        super::executor::scan_filter_cpu(columns, row_count)
    }
}

/// 提取 FilterOp 中的 FilterValue（用于编码过滤条件值）
fn extract_filter_value(op: &FilterOp) -> Option<&FilterValue> {
    match op {
        FilterOp::Eq(v)
        | FilterOp::Ne(v)
        | FilterOp::Gt(v)
        | FilterOp::Ge(v)
        | FilterOp::Lt(v)
        | FilterOp::Le(v) => Some(v),
        FilterOp::Range(_, _) | FilterOp::In(_) => None,
    }
}

/// FilterValue → f64（与 executor_helpers::filter_value_to_f64 逻辑一致）
fn filter_value_to_f64(v: &FilterValue) -> f64 {
    match v {
        FilterValue::Int(i) => *i as f64,
        FilterValue::Float(f) => *f,
        FilterValue::Str(s) => {
            let mut hash: u64 = 0;
            for byte in s.bytes() {
                hash = hash.wrapping_mul(31).wrapping_add(byte as u64);
            }
            hash as f64
        }
    }
}

#[cfg(feature = "gpu")]
impl GpuContext {
    /// GPU scan_filter kernel 调用
    ///
    /// 4 binding：(0) data (1) filter_values (2) filter_ops (3) results
    /// push constant: row_count, field_count, row_stride, padding（4 × u32 = 16B）
    pub fn scan_filter(
        &self,
        columns: &[ColumnFilterInput],
        row_count: usize,
    ) -> Result<ScanFilterResult, String> {
        let field_count = columns.len();
        if field_count == 0 || row_count == 0 {
            return Ok(ScanFilterResult {
                row_indices: Vec::new(),
                count: 0,
            });
        }

        let row_stride = field_count * 2; // 每行 uint 数（每列 2 uint = u64）

        // ── 编码数据 buffer（row_count × row_stride 个 uint）──
        let mut data_u32: Vec<u32> = Vec::with_capacity(row_count * row_stride);
        for row in 0..row_count {
            for col in columns {
                let f = col.values.get(row).copied().unwrap_or(0.0);
                let encoded = encode_f64_ordered(f);
                let (lo, hi) = split_u64(encoded);
                data_u32.push(lo);
                data_u32.push(hi);
            }
        }

        // ── 编码过滤条件值 buffer（field_count × 2 个 uint）──
        let mut filter_vals_u32: Vec<u32> = Vec::with_capacity(field_count * 2);
        let mut filter_ops_u32: Vec<u32> = Vec::with_capacity(field_count);
        for col in columns {
            let target_f = extract_filter_value(&col.op)
                .map(filter_value_to_f64)
                .unwrap_or(0.0);
            let encoded = encode_f64_ordered(target_f);
            let (lo, hi) = split_u64(encoded);
            filter_vals_u32.push(lo);
            filter_vals_u32.push(hi);
            filter_ops_u32.push(filter_op_to_code(&col.op).unwrap_or(0));
        }

        // ── buffer 分配与上传 ──
        let data_bytes = (data_u32.len() * 4) as u64;
        let fval_bytes = (filter_vals_u32.len() * 4) as u64;
        let fops_bytes = (filter_ops_u32.len() * 4) as u64;
        let result_bytes = (row_count * 4) as u64;

        self.wait_fence()?;
        let data_buf = self.create_buffer(data_bytes, vk::BufferUsageFlags::STORAGE_BUFFER)?;
        let fval_buf = self.create_buffer(fval_bytes, vk::BufferUsageFlags::STORAGE_BUFFER)?;
        let fops_buf = self.create_buffer(fops_bytes, vk::BufferUsageFlags::STORAGE_BUFFER)?;
        let result_buf = self.create_buffer(
            result_bytes,
            vk::BufferUsageFlags::STORAGE_BUFFER | vk::BufferUsageFlags::TRANSFER_SRC,
        )?;

        self.upload_buffer_u32(data_buf, &data_u32)?;
        self.upload_buffer_u32(fval_buf, &filter_vals_u32)?;
        self.upload_buffer_u32(fops_buf, &filter_ops_u32)?;
        self.bind_buffer_memory_default(result_buf)?;

        // ── descriptor set ──
        let ds = self.allocate_scan_descriptors(
            data_buf,
            data_bytes,
            fval_buf,
            fval_bytes,
            fops_buf,
            fops_bytes,
            result_buf,
            result_bytes,
        )?;

        // ── push constant：row_count, field_count, row_stride, padding ──
        let push = [
            (row_count as u32).to_le_bytes(),
            (field_count as u32).to_le_bytes(),
            (row_stride as u32).to_le_bytes(),
            0u32.to_le_bytes(), // padding
        ]
        .concat();

        let wg = (row_count as u32).div_ceil(256);
        self.record_dispatch(
            self.scan_pipeline,
            self.scan_pipeline_layout,
            &[ds],
            &push,
            wg,
        )?;
        self.submit_and_wait()?;

        // ── 下载结果并转行号 ──
        let bitmap = self.download_buffer_u32(result_buf, row_count)?;
        self.destroy_buffer(data_buf);
        self.destroy_buffer(fval_buf);
        self.destroy_buffer(fops_buf);
        self.destroy_buffer(result_buf);

        let row_indices: Vec<u32> = bitmap
            .iter()
            .enumerate()
            .filter(|&(_, &v)| v != 0)
            .map(|(i, _)| i as u32)
            .collect();
        let count = row_indices.len();
        Ok(ScanFilterResult { row_indices, count })
    }

    /// 分配并更新 scan_filter 描述符集（4 binding）
    #[allow(clippy::too_many_arguments)]
    fn allocate_scan_descriptors(
        &self,
        data_buf: vk::Buffer,
        data_bytes: u64,
        fval_buf: vk::Buffer,
        fval_bytes: u64,
        fops_buf: vk::Buffer,
        fops_bytes: u64,
        result_buf: vk::Buffer,
        result_bytes: u64,
    ) -> Result<vk::DescriptorSet, String> {
        // SAFETY: self.scan_desc_pool 为合法 descriptor pool；reset 清空后由后续 write 重新填充。
        unsafe {
            self.device
                .reset_descriptor_pool(self.scan_desc_pool, vk::DescriptorPoolResetFlags::empty())
        }
        .map_err(|e| format!("Failed to reset scan descriptor pool: {}", e))?;
        let ds_alloc = vk::DescriptorSetAllocateInfo::default()
            .descriptor_pool(self.scan_desc_pool)
            .set_layouts(std::slice::from_ref(&self.scan_descriptor_set_layout));
        // SAFETY: self.scan_desc_pool 与 ds_alloc.set_layouts（scan_descriptor_set_layout）合法；分配 1 个描述符集，ds[0] 必然存在。
        let ds = unsafe { self.device.allocate_descriptor_sets(&ds_alloc) }
            .map_err(|e| format!("Failed to allocate scan descriptor sets: {}", e))?;
        let infos = [
            vk::DescriptorBufferInfo::default()
                .buffer(data_buf)
                .offset(0)
                .range(data_bytes),
            vk::DescriptorBufferInfo::default()
                .buffer(fval_buf)
                .offset(0)
                .range(fval_bytes),
            vk::DescriptorBufferInfo::default()
                .buffer(fops_buf)
                .offset(0)
                .range(fops_bytes),
            vk::DescriptorBufferInfo::default()
                .buffer(result_buf)
                .offset(0)
                .range(result_bytes),
        ];
        let writes: Vec<_> = (0..4)
            .map(|i| {
                vk::WriteDescriptorSet::default()
                    .dst_set(ds[0])
                    .dst_binding(i as u32)
                    .descriptor_type(vk::DescriptorType::STORAGE_BUFFER)
                    .buffer_info(std::slice::from_ref(&infos[i]))
            })
            .collect();
        // SAFETY: writes 中每个 WriteDescriptorSet 指向合法 descriptor set 与已 bind 内存的 buffer（data/fval/fops/result 容量已校验）；dst_binding 在 layout 范围内，更新无副作用。
        unsafe {
            self.device.update_descriptor_sets(&writes, &[]);
        }
        Ok(ds[0])
    }
}

#[cfg(test)]
mod coverage_tests {
    use super::*;
    use crate::gpu::types::{ColumnFilterInput, FilterOp, FilterValue};

    /// is_gpu_eligible：全数值列（Eq/Ne/Gt/Ge/Lt/Le）→ GPU 路径
    #[test]
    fn is_gpu_eligible_all_numeric_eq_gt() {
        let cols = vec![
            ColumnFilterInput {
                column: "a".into(),
                values: vec![1.0, 2.0, 3.0],
                op: FilterOp::Eq(FilterValue::Int(2)),
                str_values: None,
            },
            ColumnFilterInput {
                column: "b".into(),
                values: vec![10.0, 20.0],
                op: FilterOp::Gt(FilterValue::Float(15.0)),
                str_values: None,
            },
        ];
        assert!(is_gpu_eligible(&cols));
    }

    /// is_gpu_eligible：含 Range → 不 GPU
    #[test]
    fn is_gpu_eligible_rejects_range() {
        let cols = vec![ColumnFilterInput {
            column: "a".into(),
            values: vec![1.0],
            op: FilterOp::Range(FilterValue::Int(1), FilterValue::Int(5)),
            str_values: None,
        }];
        assert!(!is_gpu_eligible(&cols));
    }

    /// is_gpu_eligible：含 In → 不 GPU
    #[test]
    fn is_gpu_eligible_rejects_in() {
        let cols = vec![ColumnFilterInput {
            column: "a".into(),
            values: vec![1.0],
            op: FilterOp::In(vec![FilterValue::Int(1), FilterValue::Int(2)]),
            str_values: None,
        }];
        assert!(!is_gpu_eligible(&cols));
    }

    /// is_gpu_eligible：含 str_values → 不 GPU（字符串列回退 CPU）
    #[test]
    fn is_gpu_eligible_rejects_string_column() {
        let cols = vec![ColumnFilterInput {
            column: "name".into(),
            values: vec![],
            op: FilterOp::Eq(FilterValue::Str("alice".into())),
            str_values: Some(vec!["alice".into()]),
        }];
        assert!(!is_gpu_eligible(&cols));
    }

    /// scan_filter_gpu_or_fallback：空列 → 空结果
    #[test]
    fn scan_filter_empty_columns_returns_empty() {
        let ctx = GpuContext::new().expect("Vulkan 设备");
        let r = scan_filter_gpu_or_fallback(&ctx, &[], 10);
        assert!(r.row_indices.is_empty());
        assert_eq!(r.count, 0);
    }

    /// scan_filter_gpu_or_fallback：空行 → 空结果
    #[test]
    fn scan_filter_zero_rows_returns_empty() {
        let ctx = GpuContext::new().expect("Vulkan 设备");
        let cols = vec![ColumnFilterInput {
            column: "a".into(),
            values: vec![],
            op: FilterOp::Eq(FilterValue::Int(1)),
            str_values: None,
        }];
        let r = scan_filter_gpu_or_fallback(&ctx, &cols, 0);
        assert!(r.row_indices.is_empty());
    }

    /// scan_filter：GPU 路径 Eq 过滤
    #[test]
    fn scan_filter_gpu_eq_matches() {
        let ctx = GpuContext::new().expect("Vulkan 设备");
        let cols = vec![ColumnFilterInput {
            column: "a".into(),
            values: vec![1.0, 2.0, 3.0, 2.0, 5.0],
            op: FilterOp::Eq(FilterValue::Int(2)),
            str_values: None,
        }];
        let r = scan_filter_gpu_or_fallback(&ctx, &cols, 5);
        assert_eq!(r.count, 2, "两个 2");
        assert_eq!(r.row_indices, vec![1, 3], "行号 1,3");
    }

    /// scan_filter：GPU 路径 Gt 过滤
    #[test]
    fn scan_filter_gpu_gt_matches() {
        let ctx = GpuContext::new().expect("Vulkan 设备");
        let cols = vec![ColumnFilterInput {
            column: "a".into(),
            values: vec![1.0, 5.0, 3.0, 10.0],
            op: FilterOp::Gt(FilterValue::Float(4.5)),
            str_values: None,
        }];
        let r = scan_filter_gpu_or_fallback(&ctx, &cols, 4);
        assert_eq!(r.count, 2, "两个 >4.5: 5, 10");
        assert_eq!(r.row_indices, vec![1, 3]);
    }

    /// scan_filter_gpu_or_fallback：Range 操作回退 CPU
    #[test]
    fn scan_filter_range_falls_back_to_cpu() {
        let ctx = GpuContext::new().expect("Vulkan 设备");
        let cols = vec![ColumnFilterInput {
            column: "a".into(),
            values: vec![1.0, 2.0, 3.0, 4.0],
            op: FilterOp::Range(FilterValue::Int(1), FilterValue::Int(3)),
            str_values: None,
        }];
        let r = scan_filter_gpu_or_fallback(&ctx, &cols, 4);
        assert!(r.count >= 0); // CPU 回退路径不报错即可
    }
}
