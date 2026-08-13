use super::error::EngineResult;
use super::namespace::NamespaceRuntime;
use crate::storage::bitcask::format;
use crate::storage::bitcask::vlog::{VLOG_REF_SIZE, VLogRef};

impl super::PksEngine {
    /// 解码单条记录并交付 value — `for_each_value_direct` / `for_each_value_at_ptrs` / `for_each_value_in_regions` 共享
    #[inline]
    pub(crate) fn deliver_value_from_slice<F>(
        &self,
        slice: &[u8],
        header_size: usize,
        expected_ns: u16,
        ns: &NamespaceRuntime,
        f: &mut F,
    ) where
        F: FnMut(&[u8]),
    {
        if slice.len() < header_size {
            return;
        }
        let tag = slice[0];
        let record_type = crate::storage::secure_record::provider_utils::clear_encrypted_tag(tag);
        let ns_id = u16::from_le_bytes([slice[1], slice[2]]);
        if ns_id != expected_ns {
            return;
        }
        let key_len = u16::from_le_bytes([slice[3], slice[4]]) as usize;

        // Tombstone 过滤：Bitcask append-only 设计下，sorted_index / ZoneMap
        // 返回的 ptr 可能在 remove 后仍指向旧记录（remove 只更新 hash_index
        // 和 live_keys，不更新 region 的 sorted_index）。若不在此过滤，
        // 已删除的数据会"复活"在范围查询 / ZoneMap 块扫描结果中。
        if header_size + key_len <= slice.len() {
            let key_bytes = &slice[header_size..header_size + key_len];
            if !ns.live_keys.contains(key_bytes) {
                return;
            }
        }

        if record_type == format::TAG_VLOG_INSERT {
            let vlog_ref_start = header_size + key_len;
            // AUDIT-15 🔴-3: 大 key 会使 vlog_ref_start 超过零拷贝切片固定长度(4361B),
            // 直接 &slice[vlog_ref_start..] 会越界 panic。先做边界检查,与
            // direct_scan_helpers::process_vlog_insert 一致。
            if vlog_ref_start + VLOG_REF_SIZE > slice.len() {
                return;
            }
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
                    self.deliver_value_from_slice(slice, header_size, expected_ns, &ns, &mut f);
                });
            if res.is_err() {
                // 🟠-18.39: read_zero_copy 失败后 fallback 也失败→传播错误，不静默丢行
                let value = self.read_value_at(offset, expected_ns)?;
                if let Some(value) = value {
                    f(&value);
                }
            }
        }
        Ok(())
    }

    /// A62/H87: 检查是否存在排序索引（用于 ZoneMap 过滤）
    pub fn has_sorted_index(&self, field: &str) -> bool {
        if field.is_empty() {
            return false;
        }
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
            let res: std::io::Result<()> =
                self.regions.read_zero_copy(offset, read_size, |slice| {
                    self.deliver_value_from_slice(slice, header_size, expected_ns, &ns, &mut f);
                });
            // 零拷贝快速路径失败时回退到普通 I/O，与 for_each_value_direct 语义一致
            if res.is_err() {
                // 🟠-18.39: read_zero_copy 失败后 fallback 也失败→传播错误，不静默丢行
                let value = self.read_value_at(offset, expected_ns)?;
                if let Some(value) = value {
                    f(&value);
                }
            }
        }
        Ok(())
    }
}
