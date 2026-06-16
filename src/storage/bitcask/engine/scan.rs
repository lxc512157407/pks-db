use super::error::EngineResult;
use crate::storage::bitcask::format;
use crate::storage::bitcask::vlog::VLogRef;
use serde_json;

impl super::PksEngine {
    pub fn iter(&self, ns_name: &str) -> EngineResult<Vec<(Vec<u8>, Vec<u8>)>> {
        self.iter_where(ns_name, |_| true)
    }

    pub fn iter_values(&self, ns_name: &str) -> EngineResult<Vec<Vec<u8>>> {
        let ns = self.get_ns_runtime(ns_name)?;
        let keys: Vec<Vec<u8>> = ns.live_keys.read().iter().cloned().collect();
        let mut result = Vec::with_capacity(keys.len());
        for key in keys {
            if let Some(value) = self.get_unchecked(&ns, &key)? {
                result.push(value);
            }
        }
        Ok(result)
    }

    pub fn for_each_value<F>(&self, ns_name: &str, mut f: F) -> EngineResult<()>
    where
        F: FnMut(&[u8]),
    {
        let ns = self.get_ns_runtime(ns_name)?;

        let mut sorted_offsets = ns.index.collect_all_offsets();
        sorted_offsets.sort_unstable();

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
                let value_end = value_start + value_len;
                if slice.len() >= value_end {
                    f(&slice[value_start..value_end]);
                }
            });
        }
        Ok(())
    }

    pub fn find_range_sorted(&self, field: &str, low: f64, high: f64) -> Vec<u64> {
        let mut result = Vec::new();
        for meta in self.regions.metas() {
            // 查询所有 region（包括 Active），确保不遗漏最新写入的数据
            if let Some(ptrs) = self.regions.find_range_sorted(meta.id, field, low, high) {
                result.extend(ptrs);
            }
        }
        result
    }

    /// B69: 检查字段是否在任何 region 中有排序索引
    pub fn has_sorted_index(&self, field: &str) -> bool {
        self.regions.metas().iter().any(|meta| {
            self.regions.has_sorted_index(meta.id, field)
        })
    }

    /// 按记录指针列表读取值字节，对每个值调用回调
    ///
    /// 用于学习索引候选集的精确过滤：find_range_sorted 返回候选指针后，
    /// 通过此方法逐个读取值并应用完整过滤条件。
    pub fn for_each_value_at_ptrs<F>(
        &self,
        ns_name: &str,
        ptrs: &[u64],
        mut f: F,
    ) -> EngineResult<()>
    where
        F: FnMut(&[u8]),
    {
        let ns = self.get_ns_runtime(ns_name)?;
        let expected_ns = ns.id;
        for ptr in ptrs {
            if let Ok(Some(value)) = self.read_value_at(*ptr, expected_ns) {
                f(&value);
            }
        }
        Ok(())
    }

    pub fn query_by_field(
        &self,
        ns_name: &str,
        field: &str,
        value: &serde_json::Value,
    ) -> EngineResult<Vec<(Vec<u8>, Vec<u8>)>> {
        let ns = self.get_ns_runtime(ns_name)?;
        // A62: ZoneMap 区域裁剪 — 当查询值为数值时，用 zone_map_candidates 过滤候选 region
        let zone_candidates: Option<std::collections::HashSet<u16>> =
            if let Some(num) = value.as_f64() {
                let candidates = self.zone_map_candidates(field, num);
                tracing::debug!(
                    ns = %ns_name,
                    field = %field,
                    value = %num,
                    candidate_regions = candidates.len(),
                    total_regions = self.regions.metas().len(),
                    "A62: ZoneMap 区域裁剪"
                );
                if candidates.is_empty() {
                    // 无任何 region 的 ZoneMap 覆盖该值范围，直接返回空
                    return Ok(Vec::new());
                }
                Some(candidates)
            } else {
                None
            };

        let matched_ptrs = ns.field_indexes.read().query_eq(field, value);
        if matched_ptrs.is_empty() {
            return Ok(Vec::new());
        }

        // A62: 用 ZoneMap candidates 过滤 matched_ptrs
        let filtered_ptrs: Vec<u64> = if let Some(ref candidates) = zone_candidates {
            let before = matched_ptrs.len();
            let filtered: Vec<u64> = matched_ptrs
                .into_iter()
                .filter(|ptr| {
                    let rid = super::super::region::RegionManager::region_id_of(*ptr);
                    candidates.contains(&rid)
                })
                .collect();
            if filtered.len() < before {
                tracing::debug!(
                    zone_map_filtered = before - filtered.len(),
                    zone_map_remaining = filtered.len(),
                    "A62: ZoneMap 裁剪了 {} 个不在目标 region 中的结果",
                    before - filtered.len()
                );
            }
            filtered
        } else {
            matched_ptrs.into_iter().collect()
        };

        let mut result = Vec::with_capacity(filtered_ptrs.len());
        for ptr in filtered_ptrs {
            if let Some(value_bytes) = self.read_value_at(ptr, ns.id)? {
                if let Some(key) = self.key_at_offset(ptr, ns.id) {
                    result.push((key, value_bytes));
                }
            }
        }
        Ok(result)
    }

    pub fn iter_values_where<F>(
        &self,
        ns_name: &str,
        key_predicate: F,
    ) -> EngineResult<Vec<Vec<u8>>>
    where
        F: Fn(&[u8]) -> bool,
    {
        let ns = self.get_ns_runtime(ns_name)?;
        let keys: Vec<Vec<u8>> = ns
            .live_keys
            .read()
            .iter()
            .filter(|key| key_predicate(key))
            .cloned()
            .collect();
        let mut result = Vec::with_capacity(keys.len());
        for key in keys {
            if let Some(value) = self.get_unchecked(&ns, &key)? {
                result.push(value);
            }
        }
        Ok(result)
    }

    pub fn iter_where<F>(&self, ns_name: &str, filter: F) -> EngineResult<Vec<(Vec<u8>, Vec<u8>)>>
    where
        F: Fn(&[u8]) -> bool,
    {
        let ns = self.get_ns_runtime(ns_name)?;
        let keys: Vec<Vec<u8>> = ns.live_keys.read().iter().cloned().collect();
        let mut result = Vec::with_capacity(keys.len());
        for key in keys {
            if let Some(value) = self.get_unchecked(&ns, &key)? {
                // A87: 应用过滤条件，仅保留匹配的记录
                if filter(&value) {
                    result.push((key, value));
                }
            }
        }
        Ok(result)
    }
}
