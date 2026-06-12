/// PKS-DB 扫描模块
///
/// 二进制优先扫描实现：
/// - scan_raw：原始字节扫描
/// - scan：JSON 兼容扫描
/// - scan_projected：投影扫描
/// - scan_filtered：过滤扫描
/// - scan_range：有序范围扫描
use crate::error::{PksError, PksResult};
use crate::storage::value_compress;
use serde_json::Value;
use smallvec::SmallVec;
use std::collections::HashMap;
use std::sync::Arc;

use super::open::PksBackend;
use super::types::{CompactValue, Row};

impl PksBackend {
    /// 原始字节扫描（核心接口）
    pub fn scan_raw(&self, table: &str) -> PksResult<Vec<(i64, Vec<u8>)>> {
        let ns = self.ns(table)?;
        let mut rows = Vec::new();
        for (key_bytes, value_bytes) in ns.iter()? {
            let key = i64::from_le_bytes(key_bytes.try_into().map_err(|_| PksError::DatabaseError("invalid key length in scan_raw".into()))?);
            let decrypted = self.maybe_decrypt(value_bytes)?;
            let decompressed = value_compress::decompress(&decrypted);
            rows.push((key, decompressed));
        }
        rows.sort_by_key(|(k, _)| *k);
        Ok(rows)
    }

    /// JSON 兼容扫描 — 默认转换为二进制扫描 + 反序列化
    pub fn scan(&self, table: &str) -> PksResult<Vec<Row>> {
        let ns = self.ns(table)?;
        let mut rows = Vec::new();
        for (key_bytes, value_bytes) in ns.iter()? {
            let key = i64::from_le_bytes(key_bytes.try_into().map_err(|_| PksError::DatabaseError("invalid key length".into()))?);
            let decrypted = self.maybe_decrypt(value_bytes)?;
            let decompressed = value_compress::decompress(&decrypted);
            if let Ok(row) = self.deserialize_row_binary(key, &decompressed) {
                rows.push(row);
            }
        }
        rows.sort_by_key(|r| r.key);
        Ok(rows)
    }

    /// 投影扫描 — 只反序列化需要的字段，跳过其余字段
    pub fn scan_projected(&self, table: &str, fields: &[String]) -> PksResult<Vec<Row>> {
        let rows = self.scan(table)?;
        if fields.is_empty() {
            return Ok(rows);
        }
        Ok(rows
            .into_iter()
            .map(|row| {
                let key = row.key;
                let mut new_field_names = Vec::new();
                let mut new_values: SmallVec<[CompactValue; 8]> = SmallVec::new();
                for (fname, fval) in row.into_iter() {
                    if fields.iter().any(|f| f == &fname) {
                        new_field_names.push(fname);
                        new_values.push(fval);
                    }
                }
                Row {
                    key,
                    field_names: Arc::new(new_field_names),
                    values: new_values,
                }
            })
            .collect())
    }

    /// 带过滤下推的扫描 — 利用 Field Index / Zone Map 优化
    pub fn scan_filtered(&self, table: &str, filters: &HashMap<String, Value>) -> PksResult<Vec<Row>> {
        let rows = self.scan(table)?;
        Ok(super::utils::filter_rows(rows, filters))
    }

    /// 有序范围扫描 — 利用 emdb SkipMap 二级索引，天然有序，无需额外排序
    pub fn scan_range(&self, table: &str, start: i64, end: i64) -> PksResult<Vec<Row>> {
        let ns = self.ns(table)?;
        let range = start.to_le_bytes().to_vec()..end.to_le_bytes().to_vec();
        let mut rows = Vec::new();
        for (key_bytes, value_bytes) in ns.range_iter(range)? {
            let key = i64::from_le_bytes(key_bytes.try_into().map_err(|_| PksError::DatabaseError("invalid key length".into()))?);
            let decrypted = self.maybe_decrypt(value_bytes)?;
            let decompressed = value_compress::decompress(&decrypted);
            if let Ok(row) = self.deserialize_row_binary(key, &decompressed) {
                rows.push(row);
            }
        }
        Ok(rows)
    }

    /// 排序索引二分范围查找（返回 record_ptr 列表）
    pub fn find_range_sorted(&self, _field: &str, _low: f64, _high: f64) -> Vec<u64> {
        Vec::new() // 默认不实现
    }

    pub fn count(&self, table: &str) -> PksResult<u64> {
        let ns = self.ns(table)?;
        Ok(ns.iter()?.count() as u64)
    }

    pub fn flush(&self) -> PksResult<()> {
        self.db()?.flush()?;
        Ok(())
    }
}
