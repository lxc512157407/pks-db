use super::error::EngineResult;
use crate::bitcask::format;
use std::sync::atomic::Ordering;

impl super::PksEngine {
    pub fn remove(&self, ns_name: &str, key: &[u8]) -> EngineResult<bool> {
        // F-1（BATCH-46）：读屏障——与 compact 写锁互斥（同 insert 注释）
        let _wb = self
            .write_barrier
            .read()
            .map_err(|_| super::error::EngineError::Io(std::io::Error::other("write barrier poisoned")))?;
        let ns = self.get_ns_runtime(ns_name)?;
        let old_offset = ns.index.get(key);
        if let Some(old_offset) = old_offset {
            let payload = format::encode_remove_payload(ns.id, key)?;
            self.regions.append(&payload)?; // 先持久化墓碑
            ns.index.remove(key, |_| true); // 再更新索引
            ns.live_keys.remove(key);
            ns.record_count.fetch_sub(1, Ordering::AcqRel);
            ns.field_indexes.write().remove_by_ptr(old_offset);
            // 必须同步清理 direct_index：get 路径优先查 direct_index，
            // 若不清理，删除后 get 仍会通过 di 里的旧 offset 读到已删除的值。
            // 仅 i64 主键（8 字节）且 direct_index 已启用时才需处理。
            if key.len() == 8 {
                let di_guard = ns.direct_index.read();
                if let Some(ref di) = *di_guard {
                    // Safe: key.len() == 8 ensures all byte accesses valid
                    let k = i64::from_le_bytes([key[0], key[1], key[2], key[3], key[4], key[5], key[6], key[7]]);
                    di.mark_removed(k);
                }
            }
            Ok(true)
        } else {
            Ok(false)
        }
    }
}
