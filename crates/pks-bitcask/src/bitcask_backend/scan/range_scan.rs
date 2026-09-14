/// 范围扫描和辅助操作实现
use pks_common::error::PksResult;
use crate::bitcask_backend::open::BitcaskBackend;
use crate::bitcask_backend::serialize::deserialize_row_with_graph;
use crate::bitcask_backend::utils::get_field_names;
use pks_common::value::Row;

#[allow(dead_code)]
impl BitcaskBackend {
    pub(crate) fn scan_range_impl(&self, table: &str, start: i64, end: i64) -> PksResult<Vec<Row>> {
        let values = self
            .engine
            .iter_values_where(table, |key| {
                if key.len() != 8 {
                    return false;
                }
                let key = match key.try_into() {
                    Ok(key) => i64::from_le_bytes(key),
                    Err(_) => return false,
                };
                key >= start && key < end
            })?;

        // Bug修复（覆盖率补测发现）：schema 表写入 V3 格式（首字节 0x03），
        // 原 deserialize_row_shared 只认 V2/BINCODE/JSON，V3 行被静默丢弃 →
        // schema 表范围扫描恒返回空。改用 get_impl 同款的 graph 路径（V3 typeless
        // decode 依赖 schema 字段类型表，graph 版内部自动取）。
        let shared_fn = get_field_names(table, &self.entity_graph_arc());
        let mut rows: Vec<Row> = Vec::with_capacity(values.len());
        for value_bytes in &values {
            let plain = self.open_value_bytes(value_bytes)?;
            if let Some(row) = deserialize_row_with_graph(&plain, table, &self.entity_graph_arc())
                .or_else(|| {
                    // graph 路径失败时按 shared_fn 兜底（无 schema 表的 V2/BINCODE 行）
                    crate::bitcask_backend::serialize::deserialize_row_shared(&plain, &shared_fn)
                })
            {
                rows.push(row);
            }
        }
        rows.sort_unstable_by_key(|row| row.key);
        Ok(rows)
    }

    pub(crate) fn find_range_sorted_impl(&self, field: &str, low: f64, high: f64) -> Vec<u64> {
        self.engine.find_range_sorted(field, low, high)
    }

    pub(crate) fn count_impl(&self, table: &str) -> PksResult<u64> {
        Ok(self.engine.count(table)?)
    }

    pub(crate) fn clear_table_impl(&self, table: &str) -> PksResult<()> {
        // 获取所有 key 并逐个删除
        let pairs = self
            .engine
            .iter(table)?;
        for (key, _) in &pairs {
            self.engine
                .remove(table, key)?;
        }
        Ok(())
    }

    pub(crate) fn list_tables_impl(&self) -> PksResult<Vec<String>> {
        Ok(self.engine.namespace_names())
    }
}
