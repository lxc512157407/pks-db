use super::error::EngineResult;
use crate::storage::bitcask::format;
use std::sync::atomic::Ordering;

impl super::PksEngine {
    pub fn remove(&self, ns_name: &str, key: &[u8]) -> EngineResult<bool> {
        let ns = self.get_ns_runtime(ns_name)?;
        let old = ns.index.remove(key, |_| true);
        if let Some(old_offset) = old {
            let payload = format::encode_remove_payload(ns.id, key)?;
            self.regions.append(&payload)?;
            ns.live_keys.write().remove(key);
            ns.record_count.fetch_sub(1, Ordering::AcqRel);
            // A90: 使用 fidx_worker 异步更新字段索引，避免阻塞写入
            let _ = self
                .fidx_sender
                .send((ns.id, super::fidx_worker::FidxMsg::Delete(old_offset)));
            Ok(true)
        } else {
            Ok(false)
        }
    }
}
