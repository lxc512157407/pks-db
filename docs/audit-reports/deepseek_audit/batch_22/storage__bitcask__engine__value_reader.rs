/// 零拷贝值读取模块 - 从 engine/mod.rs 拆分
///
/// 包含零拷贝快速路径和回退路径的值读取逻辑
use super::super::format;
use super::{EngineResult, PksEngine};
use crate::storage::secure_record::provider_utils::clear_encrypted_tag;

impl PksEngine {
    /// 零拷贝快速路径：从 slice 中解析 VLog 引用并读取值
    ///
    /// 返回 Some(result) 表示成功解析，None 表示 slice 数据不完整需回退
    pub(super) fn zero_copy_vlog_value(
        &self,
        slice: &[u8],
        header_size: usize,
        key_len: usize,
    ) -> Option<Option<Vec<u8>>> {
        let vlog_ref_start = header_size + key_len;
        let vlog_ref_end = vlog_ref_start + 10;
        if slice.len() < vlog_ref_end {
            return None;
        }
        let vlog_segment = u16::from_le_bytes([slice[vlog_ref_start], slice[vlog_ref_start + 1]]);
        let vlog_offset = u32::from_le_bytes([
            slice[vlog_ref_start + 2],
            slice[vlog_ref_start + 3],
            slice[vlog_ref_start + 4],
            slice[vlog_ref_start + 5],
        ]);
        let vlog_value_len = u32::from_le_bytes([
            slice[vlog_ref_start + 6],
            slice[vlog_ref_start + 7],
            slice[vlog_ref_start + 8],
            slice[vlog_ref_start + 9],
        ]);
        let vref = super::super::vlog::VLogRef {
            segment_id: vlog_segment,
            offset: vlog_offset,
            value_len: vlog_value_len,
        };
        Some(self.vlog.read(&vref).ok())
    }

    /// 零拷贝快速路径：从 slice 中解析内联普通值
    ///
    /// 返回 Some(result) 表示成功解析，None 表示 slice 数据不完整需回退
    pub(super) fn zero_copy_inline_value(
        &self,
        slice: &[u8],
        header_size: usize,
        key_len: usize,
    ) -> Option<Option<Vec<u8>>> {
        let value_len_offset = header_size + key_len;
        let value_start = value_len_offset + 4;
        if slice.len() < value_start {
            return None;
        }
        let value_len = u32::from_le_bytes([
            slice[value_len_offset],
            slice[value_len_offset + 1],
            slice[value_len_offset + 2],
            slice[value_len_offset + 3],
        ]) as usize;
        if value_len == 0 {
            return Some(Some(Vec::new()));
        }
        let value_end = value_start + value_len;
        if slice.len() >= value_end {
            Some(Some(slice[value_start..value_end].to_vec()))
        } else {
            None
        }
    }

    /// 回退路径：通过普通 I/O 解析 VLog 引用并读取值
    pub(super) fn fallback_vlog_value(
        &self,
        payload_offset: u64,
        header_size: usize,
        key_len: usize,
    ) -> EngineResult<Option<Vec<u8>>> {
        let vlog_ref_start = header_size + key_len;
        let vlog_ref = self
            .regions
            .read_at(payload_offset + vlog_ref_start as u64, 10)?;
        let vlog_segment = u16::from_le_bytes([vlog_ref[0], vlog_ref[1]]);
        let vlog_offset = u32::from_le_bytes([vlog_ref[2], vlog_ref[3], vlog_ref[4], vlog_ref[5]]);
        let vlog_value_len =
            u32::from_le_bytes([vlog_ref[6], vlog_ref[7], vlog_ref[8], vlog_ref[9]]);
        let vref = super::super::vlog::VLogRef {
            segment_id: vlog_segment,
            offset: vlog_offset,
            value_len: vlog_value_len,
        };
        Ok(self.vlog.read(&vref).ok())
    }

    /// 回退路径：通过普通 I/O 读取内联普通值
    pub(super) fn fallback_inline_value(
        &self,
        payload_offset: u64,
        header_size: usize,
        key_len: usize,
    ) -> EngineResult<Option<Vec<u8>>> {
        let value_len_offset = header_size + key_len;
        let value_len_buf = self
            .regions
            .read_at(payload_offset + value_len_offset as u64, 4)?;
        let value_len = u32::from_le_bytes(value_len_buf.as_slice().try_into().unwrap()) as usize;
        if value_len == 0 {
            return Ok(Some(Vec::new()));
        }
        let value_start = value_len_offset + 4;
        let value = self
            .regions
            .read_at(payload_offset + value_start as u64, value_len)?;
        Ok(Some(value))
    }

    /// 读取指定偏移处的值（零拷贝快速路径 + 回退路径）
    #[inline]
    pub fn read_value_at(
        &self,
        payload_offset: u64,
        expected_ns: u16,
    ) -> EngineResult<Option<Vec<u8>>> {
        let header_size = 1 + 2 + 2;
        let initial_read = header_size + 256 + 4 + 4096;
        let result = self
            .regions
            .read_zero_copy(payload_offset, initial_read, |slice| {
                if slice.len() < header_size {
                    return None;
                }
                let record_type = clear_encrypted_tag(slice[0]);
                if u16::from_le_bytes([slice[1], slice[2]]) != expected_ns {
                    return None;
                }
                let key_len = u16::from_le_bytes([slice[3], slice[4]]) as usize;
                if record_type == format::TAG_VLOG_INSERT {
                    return self.zero_copy_vlog_value(slice, header_size, key_len);
                }
                if record_type != format::TAG_INSERT {
                    return None;
                }
                self.zero_copy_inline_value(slice, header_size, key_len)
            })
            .ok()
            .flatten();
        if let Some(value) = result {
            return Ok(value);
        }
        self.read_value_fallback(payload_offset, header_size, expected_ns)
    }

    /// 回退路径：零拷贝读取失败时，通过普通 I/O 逐步读取值
    ///
    /// # ns_id 校验
    ///
    /// 与零拷贝路径保持一致：fallback 也必须校验 ns_id，否则当零拷贝因 ns_id 不匹配
    /// 返回 None 触发 fallback 时，fallback 会无视 ns 边界返回其他命名空间的数据，
    /// 构成跨命名空间数据泄露。
    pub(super) fn read_value_fallback(
        &self,
        payload_offset: u64,
        header_size: usize,
        expected_ns: u16,
    ) -> EngineResult<Option<Vec<u8>>> {
        let header = self.regions.read_at(payload_offset, header_size)?;
        // ns_id 校验：与零拷贝路径对齐，防止 fallback 跨命名空间泄露
        if u16::from_le_bytes([header[1], header[2]]) != expected_ns {
            return Ok(None);
        }
        let record_type = clear_encrypted_tag(header[0]);
        if record_type == format::TAG_VLOG_INSERT {
            let key_len = u16::from_le_bytes([header[3], header[4]]) as usize;
            return self.fallback_vlog_value(payload_offset, header_size, key_len);
        }
        if record_type != format::TAG_INSERT {
            return Ok(None);
        }
        let key_len = u16::from_le_bytes([header[3], header[4]]) as usize;
        self.fallback_inline_value(payload_offset, header_size, key_len)
    }
}
