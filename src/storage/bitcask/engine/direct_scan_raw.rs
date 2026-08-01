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

    /// 直接扫描原始记录，返回 (key, format, payload) 三元组。
    ///
    /// payload 是 [fmt 1B][key 8B] 之后的原始字节：
    /// - FORMAT_V2: bitmap(8B) + encoded values
    /// - FORMAT_BINCODE: 自描述 num_fields(4B) + field entries
    pub fn scan_raw_fmt_direct(&self, ns_name: &str) -> EngineResult<Vec<(i64, u8, Vec<u8>)>> {
        let mut result = Vec::new();
        self.scan_direct_foreach(ns_name, |key, fmt, data| {
            result.push((key, fmt, data.to_vec()));
        })?;
        Ok(result)
    }
}
