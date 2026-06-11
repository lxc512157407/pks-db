use super::error::{EngineError, EngineResult};
use crate::storage::bitcask::format;
use crate::storage::bitcask::vlog::VLogRef;

impl super::PksEngine {
    pub fn scan_raw_direct(&self, ns_name: &str) -> EngineResult<Vec<(i64, Vec<u8>)>> {
        let ns = self.get_ns_runtime(ns_name)?;
        let di_guard = ns.direct_index.read();
        let di = match di_guard.as_ref() {
            Some(di) => di,
            None => return Err(EngineError::NamespaceNotFound(ns_name.to_string())),
        };

        let sorted_offsets = di.collect_offsets();
        if sorted_offsets.is_empty() {
            return Ok(Vec::new());
        }
        let expected_ns = ns.id;
        let header_size: usize = 1 + 2 + 2;

        let first_region = super::super::region::RegionManager::region_id_of(sorted_offsets[0]);
        let journal =
            self.regions
                .get_journal(first_region)
                .ok_or_else(|| EngineError::Corrupted {
                    offset: first_region as u64,
                    reason: format!("region {} not found", first_region),
                })?;
        let max_needed = sorted_offsets
            .last()
            .map(|&rp| {
                let (_, off) = super::super::region::unpack_record_ptr(rp);
                off as u64 + 4096
            })
            .unwrap_or(0);
        journal.ensure_mmap(max_needed).ok();
        let mmap_state = journal.load_mmap();

        let mut result: Vec<(i64, Vec<u8>)> = Vec::with_capacity(sorted_offsets.len());
        let mmap_ptr = mmap_state.mmap.as_ptr();
        let mmap_len = mmap_state.mmap.len();

        for i in 0..sorted_offsets.len() {
            #[cfg(target_arch = "x86_64")]
            if i + 1 < sorted_offsets.len() {
                let (_, next_off) = super::super::region::unpack_record_ptr(sorted_offsets[i + 1]);
                let next_start = next_off as usize;
                if next_start < mmap_len {
                    unsafe {
                        std::arch::x86_64::_mm_prefetch(
                            mmap_ptr.add(next_start) as *const i8,
                            std::arch::x86_64::_MM_HINT_T0,
                        );
                    }
                }
            }

            let record_ptr = sorted_offsets[i];
            let (_region_id, offset) = super::super::region::unpack_record_ptr(record_ptr);
            let start = offset as usize;
            if start >= mmap_len {
                continue;
            }
            let end = (start + header_size + 256 + 4 + 4096).min(mmap_len);
            let slice = &mmap_state.mmap[start..end];

            if slice.len() < header_size {
                continue;
            }
            let tag = slice[0];
            let record_type = tag & !format::TAG_ENCRYPTED_BIT;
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
                        result.push((key, v[9..].to_vec()));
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
                    result.push((key, value_bytes[9..].to_vec()));
                }
            }
        }
        Ok(result)
    }
}