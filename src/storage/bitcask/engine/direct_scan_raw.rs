use super::error::EngineResult;

impl super::PksEngine {
    /// 直接扫描原始记录，复用 scan_direct_foreach 的跨 Region mmap 读取路径。
    pub fn scan_raw_direct(&self, ns_name: &str) -> EngineResult<Vec<(i64, Vec<u8>)>> {
        let mut result = Vec::new();
        self.scan_direct_foreach(ns_name, |key, _fmt, data| {
            result.push((key, data.to_vec()));
        })?;
        Ok(result)
    }
}
