use super::error::EngineResult;
use crate::storage::bitcask::format;
use crate::storage::bitcask::vlog::VLogRef;
use crate::storage::secure_record::provider_utils::clear_encrypted_tag;

impl super::PksEngine {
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

                    // Tombstone 过滤：Bitcask append-only 设计下，sorted_index / ZoneMap
                    // 返回的 ptr 可能在 remove 后仍指向旧记录（remove 只更新 hash_index
                    // 和 live_keys，不更新 region 的 sorted_index）。若不在此过滤，
                    // 已删除的数据会"复活"在范围查询 / ZoneMap 块扫描结果中。
                    //
                    // 修复 golden_test CRUD 回归：Delete Bob 后 Select(age>0) 经
                    // find_range_sorted → for_each_value_at_ptrs 路径仍返回 Bob。
                    if header_size + key_len <= slice.len() {
                        let key_bytes = &slice[header_size..header_size + key_len];
                        if !ns.live_keys.read().contains(key_bytes) {
                            return;
                        }
                    }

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
            let _: std::io::Result<()> = self.regions.read_zero_copy(offset, read_size, |slice| {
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

                // Tombstone 过滤：Bitcask append-only 设计下，sorted_index / ZoneMap
                // 返回的 ptr 可能在 remove 后仍指向旧记录（remove 只更新 hash_index
                // 和 live_keys，不更新 region 的 sorted_index）。若不在此过滤，
                // 已删除的数据会"复活"在范围查询 / ZoneMap 块扫描结果中。
                //
                // 修复 golden_test CRUD 回归：Delete Bob 后 Select(age>0) 经
                // find_range_sorted → for_each_value_at_ptrs 路径仍返回 Bob。
                if header_size + key_len <= slice.len() {
                    let key_bytes = &slice[header_size..header_size + key_len];
                    if !ns.live_keys.read().contains(key_bytes) {
                        return;
                    }
                }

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
