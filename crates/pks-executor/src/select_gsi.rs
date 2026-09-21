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

/// 将主键编码为 GSI RecordPtr（region 置 0，低 48 位保存 key）。
///
/// G3 修复：负 key 不进 GSI。原实现 `key.max(0)` 把所有负 key 钳位到
/// ptr=0——key=-5 与 key=0 共享指针，gsi_remove(-5) 会误删 key=0 的全部
/// 条目；且 48 位无法可逆编码负数（masked 值回读 `as i64` 会得到错误的
/// 大正数，probe_gsi 查错行）。返回 None 表示该 key 不索引：不写入
/// （build_gsi_records 跳过）、不删除（remove 无操作）、查询侧靠
/// probe miss 自动降级全表扫描，正确性不受影响。
fn gsi_record_ptr(key: i64) -> Option<RecordPtr> {
    (key >= 0).then_some(key as u64 & 0x0000_FFFF_FFFF_FFFF)
}

/// GSI field 键的表隔离前缀（10-🟠-4 修复）。
///
/// 根因：equality/range 索引的键原为裸 `field`，RecordPtr 编码不含表名
/// （纯 key 低 48 位）——A 表谓词查询触发 ensure_global_secondary_index
/// 全表建索引后，B 表再建索引时两表同 key 行的 ptr 混入同一
/// `(field, value)` 桶，probe_gsi lookup 返回跨表 ptr 列表，
/// `storage.get(req.table, key)` 对同 key 行各命中一次 → SELECT 行翻倍
/// （pairs_v1 line 120/168 实锤）。修复：索引键带 `"table::field"` 前缀，
/// 表间桶天然隔离；remove_ptr 走 reverse 索引记录的原始键，同样只清
/// 本表条目（跨表同 ptr 不再误删）。
pub(crate) fn gsi_field_key(table: &str, field: &str) -> String {
    format!("{table}::{field}")
}

/// 将一行数据提取为 GSI 记录（B81: 已实例化，通过 executor 方法调用）
fn build_gsi_records(table: &str, row: &Row) -> Vec<(String, String, Option<f64>, RecordPtr)> {
    // G3：负 key 不编码（见 gsi_record_ptr）
    let Some(ptr) = gsi_record_ptr(row.key) else {
        return Vec::new();
    };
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
            records.push((gsi_field_key(table, field), str_val, json.as_f64(), ptr));
        }
    }
    records
}

impl DsqpExecutor {
    /// B81: 实例级 GSI — 写入一行数据的索引记录
    pub(crate) fn gsi_update(&self, table: &str, row: &Row) {
        let records = build_gsi_records(table, row);
        if !records.is_empty() {
            self.gsi.write().build_from_records(records);
        }
    }

    /// B81: 实例级 GSI — 写路径收尾：标记表已初始化。
    ///
    /// G4 配套：写路径 gsi_update 已维护该表条目，若不标记，首次 SELECT
    /// 的 ensure_global_secondary_index 会误判未初始化而全表重建，把写路径
    /// 已压入的条目重复压入（同 ptr 两份 → SELECT 重复行）。各写路径在
    /// 索引收尾处调用（有表名上下文）。
    pub(crate) fn gsi_mark_initialized(&self, table: &str) {
        self.gsi.write().mark_table_initialized(table);
    }

    /// B81: 实例级 GSI — 删除指定主键的索引条目
    pub(crate) fn gsi_remove(&self, key: i64) {
        // G3：负 key 从未写入 GSI，remove 为无操作
        if let Some(ptr) = gsi_record_ptr(key) {
            self.gsi.write().remove_ptr(ptr);
        }
    }

    /// 确保 GSI 在冷启动或恢复后有可用索引数据。
    ///
    /// G4 修复：按表判定初始化（H13 的 `is_table_initialized`/
    /// `mark_table_initialized`），替代原全局 `total_entries()>0` 门槛——
    /// 原实现在 A 表触发重建后，B 表的查询会因全局非空而永远跳过重建，
    /// 冷启动第二表 GSI 永空（probe miss 退全表扫，正确但慢）。
    pub(super) fn ensure_global_secondary_index(&self, table: &str) -> PksResult<()> {
        if self.gsi.read().is_table_initialized(table) {
            return Ok(());
        }
        for row in self.storage.scan(table)? {
            self.gsi_update(table, &row);
        }
        self.gsi.write().mark_table_initialized(table);
        Ok(())
    }
}

// plan41.1 P0 批次C：gsi_record_ptr 编码契约 + 行提取 + executor 级生命周期
#[cfg(test)]
#[path = "select_gsi_cov_tests.rs"]
mod select_gsi_cov_tests;
