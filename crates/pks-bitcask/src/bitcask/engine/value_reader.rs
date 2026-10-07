/// 零拷贝值读取模块 - 从 engine/mod.rs 拆分
///
/// 包含零拷贝快速路径和回退路径的值读取逻辑
use super::super::format;
use super::error::EngineError;
use super::{EngineResult, PksEngine};
use crate::secure_record::provider_utils::clear_encrypted_tag;
use std::time::{SystemTime, UNIX_EPOCH};
use tracing::warn;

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
        let value_len = u32::from_le_bytes(
            value_len_buf
                .as_slice()
                .try_into()
                .map_err(|_| EngineError::Corrupted {
                    offset: payload_offset + value_len_offset as u64,
                    reason: "read_at(4) short read".into(),
                })?,
        ) as usize;
        if value_len == 0 {
            return Ok(Some(Vec::new()));
        }
        let value_start = value_len_offset + 4;
        let value = self
            .regions
            .read_at(payload_offset + value_start as u64, value_len)?;
        Ok(Some(value))
    }

    /// 读取 payload 末尾的 expires_at 字段（TTL 检查用）
    ///
    /// 布局：
    ///   Insert:    [tag:1][ns_id:2][key_len:2][key][value_len:4][value][expires_at:8]
    ///   VLogInsert: [tag:1][ns_id:2][key_len:2][key][vlog_seg:2][vlog_off:4][vlog_len:4][expires_at:8]
    fn read_expires_at(
        &self,
        payload_offset: u64,
        key_len: usize,
        record_type: u8,
    ) -> EngineResult<u64> {
        let header_size = 1 + 2 + 2;
        let expires_at_offset = if record_type == format::TAG_VLOG_INSERT {
            payload_offset + header_size as u64 + key_len as u64 + 10
        } else {
            let value_len_offset = header_size + key_len;
            let value_len_buf = self
                .regions
                .read_at(payload_offset + value_len_offset as u64, 4)?;
            let value_len = u32::from_le_bytes(
                value_len_buf
                    .as_slice()
                    .try_into()
                    .map_err(|_| EngineError::Corrupted {
                        offset: payload_offset + value_len_offset as u64,
                        reason: "read_at(4) short read".into(),
                    })?,
            ) as usize;
            payload_offset + value_len_offset as u64 + 4 + value_len as u64
        };
        let buf = self.regions.read_at(expires_at_offset, 8)?;
        Ok(u64::from_le_bytes(
            buf.as_slice()
                .try_into()
                .map_err(|_| EngineError::Corrupted {
                    offset: expires_at_offset,
                    reason: "read_at(8) short read".into(),
                })?,
        ))
    }

    /// 🟡-18.43: 校验记录是否未过期。
    ///
    /// I/O 失败或 expires_at==0 视为"未过期"（当前生产均传 0）。
    /// 明确过期返回 `Ok(false)`，调用方应将该记录视为不存在。
    pub(crate) fn check_not_expired(
        &self,
        payload_offset: u64,
        key_len: usize,
        record_type: u8,
        expected_ns: u16,
    ) -> EngineResult<bool> {
        let expires_at = match self.read_expires_at(payload_offset, key_len, record_type) {
            Ok(e) => e,
            Err(_) => return Ok(true), // I/O 失败：无法确认过期，保留 value
        };
        if expires_at > 0 {
            let now_ts = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|d| d.as_secs())
                .unwrap_or(u64::MAX); // 时间异常：保守视为未过期
            if now_ts >= expires_at {
                warn!(
                    offset = payload_offset,
                    ns = expected_ns,
                    expired_at = expires_at,
                    "read_value_*: record expired"
                );
                return Ok(false);
            }
        }
        Ok(true)
    }

    /// 读取指定偏移处的值（零拷贝快速路径 + 回退路径）
    ///
    /// 热路径优化（wire_compare 2026-10-07 Redis 线）：初始读窗口（~4.4KB）
    /// 覆盖值尾部的 expires_at 时，在同一零拷贝 slice 内直接带出 TTL——
    /// 省掉 check_not_expired → read_expires_at 的 2 次独立 read_at
    ///（每次各抢一次 journal RwLock 读锁；GET 命中路径从 3 次 journal
    /// 访问降到 1 次）。slice 覆盖不到（值超大/尾部截断）时回退老路径，
    /// 语义零变化。
    #[inline]
    pub fn read_value_at(
        &self,
        payload_offset: u64,
        expected_ns: u16,
    ) -> EngineResult<Option<Vec<u8>>> {
        let header_size = 1 + 2 + 2;
        let initial_read = header_size + 256 + 4 + 4096;
        // 🟡-18.43 + Redis 线优化：(record_type, key_len, slice 内 expires_at)
        //——第三项 None = slice 未覆盖 TTL 字段（回退 check_not_expired 老路径）
        let mut ttl_meta: Option<(u8, usize, Option<u64>)> = None;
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
                let raw = if record_type == format::TAG_VLOG_INSERT {
                    self.zero_copy_vlog_value(slice, header_size, key_len)
                } else if record_type == format::TAG_INSERT {
                    self.zero_copy_inline_value(slice, header_size, key_len)
                } else {
                    None
                };
                if raw.is_some() {
                    // 同 slice 直取 expires_at：
                    // - vlog 记录：vlog_ref(10B) 之后 8B
                    // - inline 记录：value_len(4B) + value 之后 8B（值超窗口时 None 回退）
                    let expires = if record_type == format::TAG_VLOG_INSERT {
                        let start = header_size + key_len + 10;
                        slice
                            .get(start..start + 8)
                            .map(|b| u64::from_le_bytes(b.try_into().unwrap_or([0; 8])))
                    } else {
                        let value_len_offset = header_size + key_len;
                        slice
                            .get(value_len_offset..value_len_offset + 4)
                            .and_then(|len_b| {
                                let value_len =
                                    u32::from_le_bytes(len_b.try_into().unwrap_or([0; 4])) as usize;
                                let start = value_len_offset + 4 + value_len;
                                slice
                                    .get(start..start + 8)
                                    .map(|b| u64::from_le_bytes(b.try_into().unwrap_or([0; 8])))
                            })
                    };
                    ttl_meta = Some((record_type, key_len, expires));
                }
                raw
            })
            .ok()
            .flatten();
        if let Some(value) = result {
            if let Some((record_type, key_len, slice_expires)) = ttl_meta {
                // slice 直取成功：免 read_at 的过期判定；0 = 无 TTL
                if let Some(expires_at) = slice_expires
                    && expires_at > 0
                {
                    let now_ts = SystemTime::now()
                        .duration_since(UNIX_EPOCH)
                        .map(|d| d.as_secs())
                        .unwrap_or(u64::MAX);
                    if now_ts >= expires_at {
                        warn!(
                            offset = payload_offset,
                            ns = expected_ns,
                            expired_at = expires_at,
                            "read_value_at: record expired (zero-copy TTL)"
                        );
                        return Ok(None);
                    }
                }
                let _ = (record_type, key_len);
                return Ok(value);
            }
            unreachable!("raw.is_some() 时 ttl_meta 必已写入");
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
    ///
    /// 🟡-18.43 TTL：成功读取 value 后校验 expires_at，已过期返回 `Ok(None)`。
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
            let value = self.fallback_vlog_value(payload_offset, header_size, key_len)?;
            let value = match value {
                Some(v) => v,
                None => return Ok(None),
            };
            // 🟡-18.43 TTL check
            if !self.check_not_expired(payload_offset, key_len, record_type, expected_ns)? {
                return Ok(None);
            }
            return Ok(Some(value));
        }
        if record_type != format::TAG_INSERT {
            return Ok(None);
        }
        let key_len = u16::from_le_bytes([header[3], header[4]]) as usize;
        let value = self.fallback_inline_value(payload_offset, header_size, key_len)?;
        let value = match value {
            Some(v) => v,
            None => return Ok(None),
        };
        // 🟡-18.43 TTL check
        if !self.check_not_expired(payload_offset, key_len, record_type, expected_ns)? {
            return Ok(None);
        }
        Ok(Some(value))
    }
}
