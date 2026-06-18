use super::error::{EngineError, EngineResult};
use crate::storage::bitcask::format;
use crate::storage::bitcask::vlog::VLogRef;
use crate::storage::secure_record::provider_utils::clear_encrypted_tag;

impl super::PksEngine {
    pub fn scan_direct_foreach<F>(&self, ns_name: &str, mut f: F) -> EngineResult<()>
    where
        F: FnMut(i64, u8, &[u8]),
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
        let mut region_max: std::collections::HashMap<u16, u64> = std::collections::HashMap::new();
        for &rp in &sorted_offsets {
            let (rid, off) = super::super::region::unpack_record_ptr(rp);
            let needed = off + 4096;
            region_max
                .entry(rid)
                .and_modify(|m| *m = (*m).max(needed))
                .or_insert(needed);
        }

        let mut current_region: u16 = u16::MAX;
        let mut mmap_arc: Option<std::sync::Arc<crate::storage::bitcask::journal::MmapState>> =
            None;
        let mut mmap_len: usize = 0;

        for i in 0..sorted_offsets.len() {
            let record_ptr = sorted_offsets[i];
            let (region_id, offset) = super::super::region::unpack_record_ptr(record_ptr);

            // 如果换了 region，重新加载对应 region 的 mmap
            if region_id != current_region {
                current_region = region_id;
                let journal =
                    self.regions
                        .get_journal(region_id)
                        .ok_or_else(|| EngineError::Corrupted {
                            offset: region_id as u64,
                            reason: format!("region {} not found", region_id),
                        })?;
                let max_needed = region_max.get(&region_id).copied().unwrap_or(offset + 4096);
                journal.ensure_mmap(max_needed).ok();
                mmap_arc = Some(journal.load_mmap());
                mmap_len = mmap_arc.as_ref().map(|m| m.mmap.len()).unwrap_or(0);
            }

            #[cfg(target_arch = "x86_64")]
            if i + 1 < sorted_offsets.len() {
                let (next_region, next_off) =
                    super::super::region::unpack_record_ptr(sorted_offsets[i + 1]);
                // 仅当下一条记录在同一 region 时才预取
                if next_region == current_region {
                    let next_start = next_off as usize;
                    if next_start < mmap_len {
                        if let Some(ref ms) = mmap_arc {
                            unsafe {
                                std::arch::x86_64::_mm_prefetch(
                                    ms.mmap.as_ptr().add(next_start) as *const i8,
                                    std::arch::x86_64::_MM_HINT_T0,
                                );
                            }
                        }
                    }
                }
            }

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
                let vlog_ref_start = header_size + key_len;
                let vlog_ref_end = vlog_ref_start + 10;
                if slice.len() < vlog_ref_end {
                    continue;
                }
                let vref = VLogRef {
                    segment_id: u16::from_le_bytes([
                        slice[vlog_ref_start],
                        slice[vlog_ref_start + 1],
                    ]),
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
                    let fmt = v[0];
                    if v.len() > 9 && (fmt == format::FORMAT_BINCODE || fmt == format::FORMAT_V2) {
                        let key = i64::from_le_bytes(v[1..9].try_into().unwrap());
                        f(key, fmt, &v[9..]);
                    }
                }
                continue;
            }

            if record_type != format::TAG_INSERT {
                continue;
            }
            let value_len_offset = header_size + key_len;
            let value_start = value_len_offset + 4;
            if slice.len() < value_start {
                continue;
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
                let fmt = value_bytes[0];
                if value_bytes.len() > 9
                    && (fmt == format::FORMAT_BINCODE || fmt == format::FORMAT_V2)
                {
                    let key = i64::from_le_bytes(value_bytes[1..9].try_into().unwrap());
                    f(key, fmt, &value_bytes[9..]);
                }
            }
        }
        Ok(())
    }

    pub fn for_each_value_direct<F>(&self, ns_name: &str, mut f: F) -> EngineResult<()>
    where
        F: FnMut(&[u8]),
    {
        let ns = self.get_ns_runtime(ns_name)?;
        let di_guard = ns.direct_index.read();
        let di = match di_guard.as_ref() {
            Some(di) => di,
            None => return self.for_each_value(ns_name, f),
        };

        let sorted_offsets = di.collect_offsets();

        let expected_ns = ns.id;
        let header_size = 1 + 2 + 2;
        let read_size = header_size + 256 + 4 + 4096;

        const PREFETCH_DIST: usize = 2;
        for i in 0..sorted_offsets.len() {
            for j in 1..=PREFETCH_DIST {
                if i + j < sorted_offsets.len() {
                    self.regions.prefetch_at(sorted_offsets[i + j]);
                }
            }
            let offset = sorted_offsets[i];
            let res: std::io::Result<()> =
                self.regions.read_zero_copy(offset, read_size, |slice| {
                    if slice.len() < header_size {
                        return;
                    }
                    let tag = slice[0];
                    let record_type = clear_encrypted_tag(tag);
                    let ns_id = u16::from_le_bytes([slice[1], slice[2]]);
                    if ns_id != expected_ns {
                        return;
                    }
                    let key_len = u16::from_le_bytes([slice[3], slice[4]]) as usize;

                    if record_type == format::TAG_VLOG_INSERT {
                        let vlog_ref_start = header_size + key_len;
                        let Some(vref) = VLogRef::decode(&slice[vlog_ref_start..]) else {
                            return;
                        };
                        if let Ok(v) = self.vlog.read(&vref) {
                            f(&v);
                        }
                        return;
                    }

                    if record_type != format::TAG_INSERT {
                        return;
                    }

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

                    if value_len == 0 {
                        f(&[]);
                        return;
                    }

                    let value_end = value_start + value_len;
                    if slice.len() >= value_end {
                        f(&slice[value_start..value_end]);
                    }
                });
            if res.is_err() {
                if let Ok(Some(value)) = self.read_value_at(offset, expected_ns) {
                    f(&value);
                }
            }
        }
        Ok(())
    }

    /// A62/H87: 检查是否存在排序索引（用于 ZoneMap 过滤）
    ///
    /// H87 修复：之前只要 field 非空就返回 true，导致无 ZoneMap 数据时
    /// 也激活 ZoneMap 路径。现在检查 ZoneMap 是否真的存在该字段的统计。
    pub fn has_sorted_index(&self, field: &str) -> bool {
        if field.is_empty() {
            return false;
        }
        // 检查任一 Region 的 ZoneMap 是否包含该字段
        self.regions
            .metas()
            .iter()
            .any(|m| m.field_zone.fields.contains_key(field))
    }

    /// A62: 在给定的偏移列表上迭代读取值
    pub fn for_each_value_at_ptrs<F>(
        &self,
        ns_name: &str,
        offsets: &[u64],
        mut f: F,
    ) -> EngineResult<()>
    where
        F: FnMut(&[u8]),
    {
        let ns = self.get_ns_runtime(ns_name)?;
        let expected_ns = ns.id;
        let header_size = 1 + 2 + 2;
        let read_size = header_size + 256 + 4 + 4096;

        for &offset in offsets {
            let _: std::io::Result<()> =
                self.regions.read_zero_copy(offset, read_size, |slice| {
                    if slice.len() < header_size {
                        return;
                    }
                    let tag = slice[0];
                    let record_type = tag & !format::TAG_ENCRYPTED_BIT;
                    let ns_id = u16::from_le_bytes([slice[1], slice[2]]);
                    if ns_id != expected_ns {
                        return;
                    }
                    let key_len = u16::from_le_bytes([slice[3], slice[4]]) as usize;

                    if record_type == format::TAG_VLOG_INSERT {
                        let vlog_ref_start = header_size + key_len;
                        let Some(vref) = VLogRef::decode(&slice[vlog_ref_start..]) else {
                            return;
                        };
                        if let Ok(v) = self.vlog.read(&vref) {
                            f(&v);
                        }
                        return;
                    }

                    if record_type != format::TAG_INSERT {
                        return;
                    }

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

                    if value_len == 0 {
                        f(&[]);
                        return;
                    }

                    let value_end = value_start + value_len;
                    if slice.len() >= value_end {
                        f(&slice[value_start..value_end]);
                    }
                });
        }
        Ok(())
    }
}
