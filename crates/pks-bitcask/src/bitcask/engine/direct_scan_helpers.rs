//! direct_scan 辅助方法 — scan_direct_foreach（mmap 跨 region 预取扫描）
//!
//! 从 direct_scan.rs 拆分而来，包含最复杂的 mmap 跨 region 扫描逻辑，
//! 以满足铁律 2（文件长度限制）的余量要求。

use super::error::{EngineError, EngineResult};
use crate::bitcask::format;
use crate::bitcask::vlog::VLogRef;
use crate::secure_record::provider_utils::clear_encrypted_tag;

impl super::PksEngine {
    pub fn scan_direct_foreach<F>(&self, ns_name: &str, mut f: F) -> EngineResult<()>
    where
        F: FnMut(i64, u8, &[u8]),
    {
        self.scan_direct_foreach_ptr(ns_name, |key, fmt, data, _ptr| {
            f(key, fmt, data);
        })
    }

    /// ptr 感知变体（P1-S1，codeview 2026-09-27）：回调额外携带每条记录的
    /// record_ptr（扫描时刻的版本号）。rotate 清理凭它做 offset re-check——
    /// append-only 下 ptr 单调，`当前 ptr == 扫描 ptr ⇔ scan 后无并发写`。
    pub fn scan_direct_foreach_ptr<F>(&self, ns_name: &str, mut f: F) -> EngineResult<()>
    where
        F: FnMut(i64, u8, &[u8], u64),
    {
        let ns = self.get_ns_runtime(ns_name)?;
        let di_guard = ns.direct_index.read();
        let di = match di_guard.as_ref() {
            Some(di) => di,
            None => return Err(EngineError::NamespaceNotFound(ns_name.to_string())),
        };

        let sorted_offsets = di.collect_offsets();
        if sorted_offsets.is_empty() {
            return Ok(());
        }
        let expected_ns = ns.id;
        let header_size: usize = 1 + 2 + 2;

        // A89: 按记录指针的 region 分组，分别加载 mmap
        // 原代码只加载第一个 region 的 mmap，导致跨 region 记录被静默跳过（start >= mmap_len）
        // 预计算每个 region 的最大偏移需求，确保 mmap 覆盖完整
        let region_max = compute_region_max(&sorted_offsets);

        let mut current_region: u16 = u16::MAX;
        let mut mmap_arc: Option<std::sync::Arc<crate::bitcask::journal::MmapState>> =
            None;
        let mut mmap_len: usize = 0;

        for i in 0..sorted_offsets.len() {
            let record_ptr = sorted_offsets[i];
            let (region_id, offset) = super::super::region::unpack_record_ptr(record_ptr);

            // 如果换了 region，重新加载对应 region 的 mmap
            if region_id != current_region {
                let loaded = self.reload_mmap_for_region(region_id, &region_max, offset);
                current_region = region_id;
                mmap_arc = loaded.0;
                mmap_len = loaded.1;
            }

            // x86_64 预取下一条记录（同 region 时）
            #[cfg(target_arch = "x86_64")]
            self.prefetch_next_record(i, &sorted_offsets, current_region, mmap_len, &mmap_arc);

            let start = offset as usize;
            if start >= mmap_len {
                continue;
            }
            let end = (start + header_size + 256 + 4 + 4096).min(mmap_len);
            let mmap_state = match mmap_arc.as_ref() {
                Some(ms) => ms,
                None => continue,
            };
            let slice = &mmap_state.mmap[start..end];

            if slice.len() < header_size {
                continue;
            }
            let tag = slice[0];
            let record_type = clear_encrypted_tag(tag);
            let ns_id = u16::from_le_bytes([slice[1], slice[2]]);
            if ns_id != expected_ns {
                continue;
            }
            let key_len = u16::from_le_bytes([slice[3], slice[4]]) as usize;

            if record_type == format::TAG_VLOG_INSERT {
                self.process_vlog_insert(slice, header_size, key_len, record_ptr, &mut f);
                continue;
            }

            if record_type != format::TAG_INSERT {
                continue;
            }
            self.process_inline_insert(slice, header_size, key_len, record_ptr, &mut f);
        }
        Ok(())
    }

    /// 为指定 region 加载 mmap，返回 (mmap_arc, mmap_len)。
    fn reload_mmap_for_region(
        &self,
        region_id: u16,
        region_max: &std::collections::HashMap<u16, u64>,
        offset: u64,
    ) -> (
        Option<std::sync::Arc<crate::bitcask::journal::MmapState>>,
        usize,
    ) {
        let journal = self
            .regions
            .get_journal(region_id)
            .ok_or_else(|| EngineError::Corrupted {
                offset: region_id as u64,
                reason: format!("region {} not found", region_id),
            });
        let journal = match journal {
            Ok(j) => j,
            Err(_) => return (None, 0),
        };
        let max_needed = region_max.get(&region_id).copied().unwrap_or(offset + 4096);
        journal.ensure_mmap(max_needed).ok();
        let mmap_arc = Some(journal.load_mmap());
        let mmap_len = mmap_arc.as_ref().map(|m| m.mmap.len()).unwrap_or(0);
        (mmap_arc, mmap_len)
    }

    /// x86_64 专用：预取下一条同 region 记录到 L1（仅在 x86_64 编译）。
    #[cfg(target_arch = "x86_64")]
    fn prefetch_next_record(
        &self,
        i: usize,
        sorted_offsets: &[u64],
        current_region: u16,
        mmap_len: usize,
        mmap_arc: &Option<std::sync::Arc<crate::bitcask::journal::MmapState>>,
    ) {
        if i + 1 >= sorted_offsets.len() {
            return;
        }
        let (next_region, next_off) =
            super::super::region::unpack_record_ptr(sorted_offsets[i + 1]);
        // 仅当下一条记录在同一 region 时才预取
        if next_region != current_region {
            return;
        }
        let next_start = next_off as usize;
        if next_start >= mmap_len {
            return;
        }
        if let Some(ms) = mmap_arc.as_ref() {
            // SAFETY: 前一行已校验 `next_start < mmap_len`，as_ptr().add(next_start)
            // 落在 mmap 映射区域内，是有效指针；_mm_prefetch 仅做只读预取提示，无写入。
            unsafe {
                std::arch::x86_64::_mm_prefetch(
                    ms.mmap.as_ptr().add(next_start) as *const i8,
                    std::arch::x86_64::_MM_HINT_T0,
                );
            }
        }
    }

    /// 解析 VLogInsert 记录并回调：从 vlog 读出值后调用 f。
    fn process_vlog_insert<F>(
        &self,
        slice: &[u8],
        header_size: usize,
        key_len: usize,
        record_ptr: u64,
        f: &mut F,
    ) where
        F: FnMut(i64, u8, &[u8], u64),
    {
        let vlog_ref_start = header_size + key_len;
        let vlog_ref_end = vlog_ref_start + 10;
        if slice.len() < vlog_ref_end {
            return;
        }
        let vref = VLogRef {
            segment_id: u16::from_le_bytes([slice[vlog_ref_start], slice[vlog_ref_start + 1]]),
            offset: u32::from_le_bytes([
                slice[vlog_ref_start + 2],
                slice[vlog_ref_start + 3],
                slice[vlog_ref_start + 4],
                slice[vlog_ref_start + 5],
            ]),
            value_len: u32::from_le_bytes([
                slice[vlog_ref_start + 6],
                slice[vlog_ref_start + 7],
                slice[vlog_ref_start + 8],
                slice[vlog_ref_start + 9],
            ]),
        };
        if let Ok(v) = self.vlog.read(&vref) {
            if let Some(&fmt) = v.first() {
                if v.len() > 9
                    && (fmt == format::FORMAT_BINCODE
                        || fmt == format::FORMAT_V2
                        || fmt == pks_common::binary_codec::FORMAT_V3)
                {
                    let key = i64::from_le_bytes([
                        v[1], v[2], v[3], v[4], v[5], v[6], v[7], v[8],
                    ]);
                    f(key, fmt, &v[9..], record_ptr);
                }
            }
        }
    }

    /// 解析内联 Insert 记录并回调：值直接跟在 key 后。
    fn process_inline_insert<F>(
        &self,
        slice: &[u8],
        header_size: usize,
        key_len: usize,
        record_ptr: u64,
        f: &mut F,
    ) where
        F: FnMut(i64, u8, &[u8], u64),
    {
        let value_len_offset = header_size + key_len;
        let value_start = value_len_offset + 4;
        if slice.len() < value_start {
            return;
        }
        let value_len = u32::from_le_bytes([
            slice[value_len_offset],
            slice[value_len_offset + 1],
            slice[value_len_offset + 2],
            slice[value_len_offset + 3],
        ]) as usize;
        let value_end = value_start + value_len;
        if slice.len() >= value_end && value_len > 0 {
            let value_bytes = &slice[value_start..value_end];
            if let Some(&fmt) = value_bytes.first() {
                if value_bytes.len() > 9
                    && (fmt == format::FORMAT_BINCODE
                        || fmt == format::FORMAT_V2
                        || fmt == pks_common::binary_codec::FORMAT_V3)
                {
                    let key = i64::from_le_bytes([
                        value_bytes[1],
                        value_bytes[2],
                        value_bytes[3],
                        value_bytes[4],
                        value_bytes[5],
                        value_bytes[6],
                        value_bytes[7],
                        value_bytes[8],
                    ]);
                    f(key, fmt, &value_bytes[9..], record_ptr);
                }
            }
        }
    }
}

/// 预计算每个 region 的最大偏移需求，确保 mmap 覆盖完整。
fn compute_region_max(sorted_offsets: &[u64]) -> std::collections::HashMap<u16, u64> {
    let mut region_max: std::collections::HashMap<u16, u64> = std::collections::HashMap::new();
    for &rp in sorted_offsets {
        let (rid, off) = super::super::region::unpack_record_ptr(rp);
        let needed = off + 4096;
        region_max
            .entry(rid)
            .and_modify(|m| *m = (*m).max(needed))
            .or_insert(needed);
    }
    region_max
}
