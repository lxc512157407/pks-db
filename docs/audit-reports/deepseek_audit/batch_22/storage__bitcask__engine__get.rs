use super::error::EngineResult;
use super::namespace::NamespaceRuntime;
use crate::storage::bitcask::format;
use crate::storage::bitcask::vlog::ScanMode;
use crate::storage::secure_record::provider_utils::clear_encrypted_tag;

impl super::PksEngine {
    pub fn get(&self, ns_name: &str, key: &[u8]) -> EngineResult<Option<Vec<u8>>> {
        // OPT-1: 点查路径禁用 mmap 预读，减少 eMMC 带宽浪费
        let _ = self.regions.advise_all(ScanMode::PointLookup);
        let _ = self.vlog.advise_access_pattern(ScanMode::PointLookup);

        let ns = self.get_ns_runtime(ns_name)?;

        if key.len() == 8 {
            let di_guard = ns.direct_index.read();
            if let Some(ref di) = *di_guard {
                // Safe: key.len() == 8 ensures try_into() to [u8; 8] always succeeds
                let k = i64::from_le_bytes(key.try_into().expect("key length verified as 8 bytes"));
                if let Some(off) = di.get(k) {
                    return self.read_value_at(off, ns.id);
                }
                // DirectIndex 未命中（key 超出容量或 open 后新插入），回退到哈希索引
            }
        }

        let offset = match ns.index.get(key) {
            Some(off) => off,
            None => return Ok(None),
        };

        let header_size = 1 + 2 + 2;
        let initial_read = header_size + 256 + 4 + 4096;

        let result: Option<Option<Vec<u8>>> = self
            .regions
            .read_zero_copy(offset, initial_read, |slice| {
                if slice.len() < header_size {
                    return None;
                }
                let tag = slice[0];
                let record_type = clear_encrypted_tag(tag);
                if record_type != format::TAG_INSERT && record_type != format::TAG_VLOG_INSERT {
                    return None;
                }
                let ns_id = u16::from_le_bytes([slice[1], slice[2]]);
                if ns_id != ns.id {
                    return None;
                }
                let key_len = u16::from_le_bytes([slice[3], slice[4]]) as usize;
                let key_end = header_size + key_len;

                if slice.len() < key_end || slice[header_size..key_end] != *key {
                    return None;
                }

                if record_type == format::TAG_VLOG_INSERT {
                    return None;
                }

                if slice.len() < key_end + 4 {
                    return None;
                }
                let value_len = u32::from_le_bytes([
                    slice[key_end],
                    slice[key_end + 1],
                    slice[key_end + 2],
                    slice[key_end + 3],
                ]) as usize;
                let value_end = key_end + 4 + value_len;
                if slice.len() >= value_end {
                    Some(Some(slice[key_end + 4..value_end].to_vec()))
                } else {
                    None
                }
            })
            .ok()
            .flatten();

        if let Some(value) = result {
            return Ok(value);
        }

        self.read_value_at(offset, ns.id)
    }

    pub(crate) fn get_unchecked(
        &self,
        ns: &NamespaceRuntime,
        key: &[u8],
    ) -> EngineResult<Option<Vec<u8>>> {
        let offset = match ns.index.get(key) {
            Some(off) => off,
            None => return Ok(None),
        };
        self.read_value_at(offset, ns.id)
    }

    pub fn get_many(&self, ns_name: &str, keys: &[&[u8]]) -> EngineResult<Vec<(Vec<u8>, Vec<u8>)>> {
        let ns = self.get_ns_runtime(ns_name)?;
        let mut results = Vec::with_capacity(keys.len());
        for key in keys {
            if let Some(value) = self.get_unchecked(&ns, key)? {
                results.push((key.to_vec(), value));
            }
        }
        Ok(results)
    }
}
