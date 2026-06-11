use super::error::EngineResult;
use crate::storage::bitcask::format;
use crate::storage::bitcask::vlog::VLogRef;
use serde_json;
use std::collections::HashSet;

impl super::PksEngine {
    pub fn zone_map_candidates(&self, field: &str, value: f64) -> HashSet<u16> {
        let mut candidates = HashSet::new();
        for meta in self.regions.metas() {
            if meta.field_zone.may_match_field(field, value, value) {
                candidates.insert(meta.id);
            }
        }
        candidates
    }

    pub fn for_each_value_in_regions<F>(
        &self,
        ns_name: &str,
        candidates: &HashSet<u16>,
        mut f: F,
    ) -> EngineResult<()>
    where
        F: FnMut(&[u8]),
    {
        let ns = self.get_ns_runtime(ns_name)?;

        let mut sorted_offsets: Vec<u64> = ns
            .index
            .collect_all_offsets()
            .into_iter()
            .filter(|&offset| {
                let region_id = super::super::region::RegionManager::region_id_of(offset);
                candidates.contains(&region_id)
            })
            .collect();
        sorted_offsets.sort_unstable();

        let expected_ns = ns.id;
        let header_size = 1 + 2 + 2;
        let read_size = header_size + 256 + 4 + 4096;

        for offset in sorted_offsets {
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
                        let vlog_ref_end = vlog_ref_start + 10;
                        if slice.len() < vlog_ref_end {
                            return;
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

    pub fn query_by_fields_and(
        &self,
        ns_name: &str,
        conditions: &[(&str, serde_json::Value)],
    ) -> EngineResult<Vec<(Vec<u8>, Vec<u8>)>> {
        let ns = self.get_ns_runtime(ns_name)?;
        let refs: Vec<(&str, &serde_json::Value)> =
            conditions.iter().map(|(f, v)| (*f, v)).collect();
        let matched_ptrs = ns.field_indexes.read().query_and(&refs);
        if matched_ptrs.is_empty() {
            return Ok(Vec::new());
        }

        let mut result = Vec::with_capacity(matched_ptrs.len());
        for ptr in matched_ptrs {
            if let Some(value_bytes) = self.read_value_at(ptr, ns.id)? {
                if let Some(key) = self.key_at_offset(ptr, ns.id) {
                    result.push((key, value_bytes));
                }
            }
        }
        Ok(result)
    }

    pub fn query_by_fields_or(
        &self,
        ns_name: &str,
        conditions: &[(&str, serde_json::Value)],
    ) -> EngineResult<Vec<(Vec<u8>, Vec<u8>)>> {
        let ns = self.get_ns_runtime(ns_name)?;
        let refs: Vec<(&str, &serde_json::Value)> =
            conditions.iter().map(|(f, v)| (*f, v)).collect();
        let matched_ptrs = ns.field_indexes.read().query_or(&refs);
        if matched_ptrs.is_empty() {
            return Ok(Vec::new());
        }

        let mut result = Vec::with_capacity(matched_ptrs.len());
        for ptr in matched_ptrs {
            if let Some(value_bytes) = self.read_value_at(ptr, ns.id)? {
                if let Some(key) = self.key_at_offset(ptr, ns.id) {
                    result.push((key, value_bytes));
                }
            }
        }
        Ok(result)
    }
}