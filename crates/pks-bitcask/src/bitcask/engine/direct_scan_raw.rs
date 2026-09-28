use super::error::EngineResult;

impl super::PksEngine {
    /// 直接扫描原始记录，复用 scan_direct_foreach 的跨 Region mmap 读取路径。
    ///
    /// # 调用契约（2026-09-13 覆盖补测期间确认）
    /// - 前置：ns 已启用 DirectIndex（未启用 → NamespaceNotFound）；
    /// - value 须为**行格式**（首字节 fmt ∈ {BINCODE, V2, V3}）：裸 KV 字符串等
    ///   非行格式 value 会被 `process_inline_insert` 静默跳过（返回结果不含该行）；
    /// - 仅可见已 flush 数据：mmap 只覆盖已落盘 journal，未 flush 行不可见；
    /// - 满足上述条件时返回 `(key, 行格式 payload)` 全量列表。
    pub fn scan_raw_direct(&self, ns_name: &str) -> EngineResult<Vec<(i64, Vec<u8>)>> {
        let mut result = Vec::new();
        self.scan_direct_foreach(ns_name, |key, _fmt, data| {
            result.push((key, data.to_vec()));
        })?;
        Ok(result)
    }

    /// 直接扫描原始记录，返回 (key, format, payload) 三元组。
    ///
    /// 调用契约同 [`Self::scan_raw_direct`]（行格式 value + DirectIndex 已启用 + 已 flush）。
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

    /// ptr 感知变体（P1-S1）：返回 (key, format, payload, record_ptr)。
    /// record_ptr 是扫描时刻的版本号，供 rotate 清理做 offset re-check。
    /// 调用契约同 [`Self::scan_raw_fmt_direct`]。
    pub fn scan_raw_fmt_direct_with_ptr(
        &self,
        ns_name: &str,
    ) -> EngineResult<Vec<(i64, u8, Vec<u8>, u64)>> {
        let mut result = Vec::new();
        self.scan_direct_foreach_ptr(ns_name, |key, fmt, data, ptr| {
            result.push((key, fmt, data.to_vec(), ptr));
        })?;
        Ok(result)
    }
}
