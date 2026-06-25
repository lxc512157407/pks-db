use super::DsqpExecutor;
/// 全局二级索引 (GSI) 管理模块
///
/// 职责：
/// 1. 主键编码为 GSI RecordPtr
/// 2. 从行数据构建索引记录
/// 3. 索引写入/删除/冷启动重建
///
/// 从 select.rs 拆分，保持单文件职责单一
use crate::error::PksResult;
use crate::storage::pks_backend::Row;
use crate::storage::secondary_index::RecordPtr;

// A39: 实例级查询计划缓存已迁移至 DsqpExecutor.plan_cache（B81 实例化）
// A59: 实例级全局二级索引已迁移至 DsqpExecutor.gsi（B81 实例化）

/// 将主键编码为 GSI RecordPtr（region 置 0，低 48 位保存 key）
fn gsi_record_ptr(key: i64) -> RecordPtr {
    key.max(0) as u64 & 0x0000_FFFF_FFFF_FFFF
}

/// 将一行数据提取为 GSI 记录（B81: 已实例化，通过 executor 方法调用）
fn build_gsi_records(
    row: &Row,
) -> Vec<(String, String, Option<f64>, RecordPtr)> {
    let mut records = Vec::with_capacity(row.field_names.len());
    for field in row.field_names.iter() {
        if field == "_id" || field == "id" {
            continue;
        }
        if let Some(value) = row.get(field) {
            let json = value.to_json_value();
            let str_val = json
                .as_str()
                .map(str::to_string)
                .unwrap_or_else(|| json.to_string());
            records.push((
                field.clone(),
                str_val,
                json.as_f64(),
                gsi_record_ptr(row.key),
            ));
        }
    }
    records
}

impl DsqpExecutor {
    /// B81: 实例级 GSI — 写入一行数据的索引记录
    pub(crate) fn gsi_update(&self, row: &Row) {
        let records = build_gsi_records(row);
        if !records.is_empty() {
            self.gsi.lock().build_from_records(records);
        }
    }

    /// B81: 实例级 GSI — 删除指定主键的索引条目
    pub(crate) fn gsi_remove(&self, key: i64) {
        self.gsi.lock().remove_ptr(gsi_record_ptr(key));
    }

    /// 确保 GSI 在冷启动或恢复后有可用索引数据
    pub(super) fn ensure_global_secondary_index(&self, table: &str) -> PksResult<()> {
        if self.gsi.lock().total_entries() > 0 {
            return Ok(());
        }
        for row in self.storage.scan(table)? {
            self.gsi_update(&row);
        }
        Ok(())
    }
}
