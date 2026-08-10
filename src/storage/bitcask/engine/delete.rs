use super::error::EngineResult;
use crate::storage::bitcask::format;
use std::sync::atomic::Ordering;

impl super::PksEngine {
    pub fn remove(&self, ns_name: &str, key: &[u8]) -> EngineResult<bool> {
        let ns = self.get_ns_runtime(ns_name)?;
        // 🔴-18.26 修复：WAL log-before-mutation——先 append 墓碑到 journal，
        // 再从索引移除。原顺序（先 index.remove 后 append）崩溃在两步之间→
        // 墓碑未持久化，恢复时 Insert 重放复活已删行。
        // 对比 insert.rs 正确先 append 后 index.replace。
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
                    // Safe: key.len() == 8 ensures try_into() to [u8; 8] always succeeds
                    let k =
                        i64::from_le_bytes(key.try_into().expect("key length verified as 8 bytes"));
                    di.mark_removed(k);
                }
            }
            Ok(true)
        } else {
            Ok(false)
        }
    }
}
