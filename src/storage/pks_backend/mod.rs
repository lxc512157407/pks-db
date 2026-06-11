/// PKS-DB 存储后端模块
///
/// 基于 emdb v1.0 单后端架构（Bitcask + SkipMap 有序索引）
///
/// 设计原则：二进制优先
/// - 所有 JSON 操作默认调用二进制版本（通过自动转换）
/// - 后端只需实现二进制接口，JSON 接口自动工作
/// - 后端可选择性覆盖 JSON 接口以优化特定场景
///
/// 模块结构：
/// - types：SmallStr, CompactValue, Row 类型定义
/// - serialize：序列化/反序列化函数
/// - transaction：事务类型定义
/// - open：数据库打开和初始化
/// - insert：插入操作
/// - get：主键查询
/// - update：更新操作
/// - delete：删除操作
/// - scan：扫描操作
/// - txn：事务操作
/// - utils：工具函数

pub mod types;
pub mod serialize;
pub mod transaction;
pub mod open;
pub mod insert;
pub mod get;
pub mod update;
pub mod delete;
pub mod scan;
pub mod txn;
pub mod utils;

// Re-export types
pub use types::{CompactValue, Row, SmallStr};
pub use transaction::{Transaction, TransactionStatus};
pub use open::PksBackend;

// Re-export utilities for external use
// Re-export utilities for external use
// Note: wildcard_match is pub(crate), not exported
pub use utils::{filter_rows, project_fields, apply_update_operation_to_value, eval_filter_op};

/// StorageBackend trait — 保持向后兼容
/// PksBackend 直接实现了这些方法，不需要 trait 对象
pub trait StorageBackend: Send + Sync {
    fn open(&self, path: &std::path::Path) -> crate::error::PksResult<()>;
    fn create_table(&self, entity: &crate::entity::EntityDef) -> crate::error::PksResult<()>;

    /// 全二进制写入（核心接口）
    fn insert_binary(&self, table: &str, key: i64, values: &[CompactValue]) -> crate::error::PksResult<()>;

    /// 批量全二进制写入（核心接口）
    fn insert_many_binary(&self, table: &str, rows: &[(i64, &[CompactValue])]) -> crate::error::PksResult<()> {
        for (key, values) in rows {
            self.insert_binary(table, *key, values)?;
        }
        Ok(())
    }

    /// JSON 兼容写入
    fn insert(&self, table: &str, key: i64, values: std::collections::HashMap<String, serde_json::Value>) -> crate::error::PksResult<()> {
        let field_names = crate::entity::get_entity(table)
            .map(|e| e.fields.iter().map(|f| f.name.clone()).collect::<Vec<_>>())
            .unwrap_or_else(|| values.keys().cloned().collect());
        let compact_values = utils::values_to_compact(&values, &field_names);
        self.insert_binary(table, key, &compact_values)
    }

    /// 批量 JSON 写入
    fn insert_many(&self, table: &str, rows: &[(i64, std::collections::HashMap<String, serde_json::Value>)]) -> crate::error::PksResult<()> {
        if rows.is_empty() {
            return Ok(());
        }
        let field_names = crate::entity::get_entity(table)
            .map(|e| e.fields.iter().map(|f| f.name.clone()).collect::<Vec<_>>())
            .unwrap_or_else(|| rows[0].1.keys().cloned().collect());

        let binary_rows: Vec<(i64, Vec<CompactValue>)> = rows
            .iter()
            .map(|(key, values)| {
                let compact_values = utils::values_to_compact(values, &field_names);
                (*key, compact_values)
            })
            .collect();

        let ptr_rows: Vec<(i64, &[CompactValue])> = binary_rows
            .iter()
            .map(|(k, v)| (*k, v.as_slice()))
            .collect();

        self.insert_many_binary(table, &ptr_rows)
    }

    /// 全二进制读取（核心接口）
    fn get_raw(&self, table: &str, key: i64) -> crate::error::PksResult<Option<std::sync::Arc<Vec<u8>>>>;

    /// JSON 兼容读取
    fn get(&self, table: &str, key: i64) -> crate::error::PksResult<Option<std::sync::Arc<Row>>>;

    /// 全二进制更新（核心接口）
    fn update_binary(&self, table: &str, key: i64, updates: &[CompactValue]) -> crate::error::PksResult<()>;

    /// JSON 兼容更新
    fn update(&self, table: &str, key: i64, values: std::collections::HashMap<String, serde_json::Value>) -> crate::error::PksResult<()>;

    /// 原子更新
    fn update_atomic(&self, table: &str, key: i64, atomic_data: &std::collections::HashMap<String, serde_json::Value>) -> crate::error::PksResult<()>;

    /// 全二进制删除（核心接口）
    fn delete_binary(&self, table: &str, key: i64) -> crate::error::PksResult<()>;

    /// JSON 兼容删除
    fn delete(&self, table: &str, key: i64) -> crate::error::PksResult<()> {
        self.delete_binary(table, key)
    }

    /// 原始字节扫描（核心接口）
    fn scan_raw(&self, table: &str) -> crate::error::PksResult<Vec<(i64, Vec<u8>)>>;

    /// JSON 兼容扫描
    fn scan(&self, table: &str) -> crate::error::PksResult<Vec<Row>>;

    /// 投影扫描
    fn scan_projected(&self, table: &str, fields: &[String]) -> crate::error::PksResult<Vec<Row>>;

    /// 带过滤下推的扫描
    fn scan_filtered(&self, table: &str, filters: &std::collections::HashMap<String, serde_json::Value>) -> crate::error::PksResult<Vec<Row>>;

    /// 有序范围扫描
    fn scan_range(&self, table: &str, start: i64, end: i64) -> crate::error::PksResult<Vec<Row>>;

    /// 排序索引二分范围查找（扫描 + 数值过滤实现）
    fn find_range_sorted(&self, _field: &str, _low: f64, _high: f64) -> Vec<u64> {
        Vec::new()
    }

    fn count(&self, table: &str) -> crate::error::PksResult<u64>;
    fn flush(&self) -> crate::error::PksResult<()>;

    /// 事务操作
    fn begin(&self, txn_id: &str) -> crate::error::PksResult<Transaction>;
    fn commit(&self, txn_id: &str) -> crate::error::PksResult<()>;
    fn rollback(&self, txn_id: &str) -> crate::error::PksResult<()>;
}

// 为 PksBackend 实现 StorageBackend trait 以保持向后兼容
impl StorageBackend for PksBackend {
    fn open(&self, _path: &std::path::Path) -> crate::error::PksResult<()> {
        Err(crate::error::PksError::Internal(
            "PksBackend 已初始化，请使用 PksBackend::open_path() 创建新实例".into()
        ))
    }

    fn create_table(&self, entity: &crate::entity::EntityDef) -> crate::error::PksResult<()> {
        crate::entity::register_entity(entity.clone());
        Ok(())
    }

    fn insert_binary(&self, table: &str, key: i64, values: &[CompactValue]) -> crate::error::PksResult<()> {
        self.insert_binary(table, key, values)
    }

    fn insert_many_binary(&self, table: &str, rows: &[(i64, &[CompactValue])]) -> crate::error::PksResult<()> {
        self.insert_many_binary(table, rows)
    }

    fn insert(&self, table: &str, key: i64, values: std::collections::HashMap<String, serde_json::Value>) -> crate::error::PksResult<()> {
        self.insert(table, key, values)
    }

    fn insert_many(&self, table: &str, rows: &[(i64, std::collections::HashMap<String, serde_json::Value>)]) -> crate::error::PksResult<()> {
        self.insert_many(table, rows)
    }

    fn get_raw(&self, table: &str, key: i64) -> crate::error::PksResult<Option<std::sync::Arc<Vec<u8>>>> {
        self.get_raw(table, key)
    }

    fn get(&self, table: &str, key: i64) -> crate::error::PksResult<Option<std::sync::Arc<Row>>> {
        self.get(table, key)
    }

    fn update_binary(&self, table: &str, key: i64, updates: &[CompactValue]) -> crate::error::PksResult<()> {
        self.update_binary(table, key, updates)
    }

    fn update(&self, table: &str, key: i64, values: std::collections::HashMap<String, serde_json::Value>) -> crate::error::PksResult<()> {
        self.update(table, key, values)
    }

    fn update_atomic(&self, table: &str, key: i64, atomic_data: &std::collections::HashMap<String, serde_json::Value>) -> crate::error::PksResult<()> {
        self.update_atomic(table, key, atomic_data)
    }

    fn delete_binary(&self, table: &str, key: i64) -> crate::error::PksResult<()> {
        self.delete_binary(table, key)
    }

    fn delete(&self, table: &str, key: i64) -> crate::error::PksResult<()> {
        self.delete(table, key)
    }

    fn scan_raw(&self, table: &str) -> crate::error::PksResult<Vec<(i64, Vec<u8>)>> {
        self.scan_raw(table)
    }

    fn scan(&self, table: &str) -> crate::error::PksResult<Vec<Row>> {
        self.scan(table)
    }

    fn scan_projected(&self, table: &str, fields: &[String]) -> crate::error::PksResult<Vec<Row>> {
        self.scan_projected(table, fields)
    }

    fn scan_filtered(&self, table: &str, filters: &std::collections::HashMap<String, serde_json::Value>) -> crate::error::PksResult<Vec<Row>> {
        self.scan_filtered(table, filters)
    }

    fn scan_range(&self, table: &str, start: i64, end: i64) -> crate::error::PksResult<Vec<Row>> {
        self.scan_range(table, start, end)
    }

    fn count(&self, table: &str) -> crate::error::PksResult<u64> {
        self.count(table)
    }

    fn flush(&self) -> crate::error::PksResult<()> {
        self.flush()
    }

    fn begin(&self, txn_id: &str) -> crate::error::PksResult<Transaction> {
        self.begin(txn_id)
    }

    fn commit(&self, txn_id: &str) -> crate::error::PksResult<()> {
        self.commit(txn_id)
    }

    fn rollback(&self, txn_id: &str) -> crate::error::PksResult<()> {
        self.rollback(txn_id)
    }
}
