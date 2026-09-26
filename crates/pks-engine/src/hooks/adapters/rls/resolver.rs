use super::*;
/// 真存储 owner 解析器：`storage.get(table, key)` 点查 + 从行数据按
/// `row.field_names` 定位归属列（O(1) 索引，无全行扫描）。
///
/// `lookup_row` 三态语义见 [`RowOwnerLookup`]。存储瞬态错误（get Err）按
/// `Missing` 收敛——后续真实写入会再次失败，闸门不放大存储故障为集群不可写。
pub struct StorageRowOwnerResolver {
    storage: std::sync::Arc<dyn crate::storage::pks_backend::StorageBackend>,
}

impl StorageRowOwnerResolver {
    pub fn new(storage: std::sync::Arc<dyn crate::storage::pks_backend::StorageBackend>) -> Self {
        Self { storage }
    }

    pub(crate) fn owner_of_row(row: &crate::storage::pks_backend::Row) -> RowOwnerLookup {
        let Some(idx) = row
            .field_names
            .iter()
            .position(|n| n == crate::auth::OWNER_FIELD)
        else {
            // 行 schema 无归属列（旧行短 schema）：按孤儿行处理（fail-closed）。
            return RowOwnerLookup::NullOwner;
        };
        match row.values.get(idx) {
            None => RowOwnerLookup::NullOwner, // 短行（V3 尾追加列，旧数据补 Null）
            Some(crate::storage::pks_backend::CompactValue::Null) => RowOwnerLookup::NullOwner,
            Some(crate::storage::pks_backend::CompactValue::SmallStr(s)) => {
                RowOwnerLookup::Owner(serde_json::Value::String(s.as_str().to_string()))
            }
            Some(crate::storage::pks_backend::CompactValue::String(s)) => {
                RowOwnerLookup::Owner(serde_json::Value::String(s.clone()))
            }
            // 归属列类型异常（非字符串）：按"值存在"处理，字节精确比较自然拒绝。
            Some(other) => RowOwnerLookup::Owner(serde_json::Value::String(other.to_string())),
        }
    }
}

impl RowOwnerResolver for StorageRowOwnerResolver {
    fn lookup(&self, table: &str, key: i64) -> Option<serde_json::Value> {
        match self.lookup_row(table, key) {
            Some(RowOwnerLookup::Owner(v)) => Some(v),
            _ => None,
        }
    }

    fn lookup_many(&self, table: &str, keys: &[i64]) -> Option<Vec<Option<serde_json::Value>>> {
        // 批量契约：O(批) 点查（key_index O(1)/次），无逐行 IO 放大；
        // 后续可升级为真正的 multi-get。
        Some(keys.iter().map(|&k| self.lookup(table, k)).collect())
    }

    fn lookup_row(&self, table: &str, key: i64) -> Option<RowOwnerLookup> {
        self.storage
            .get(table, key)
            .ok()
            .flatten()
            .map(|row| Self::owner_of_row(&row))
    }
}

