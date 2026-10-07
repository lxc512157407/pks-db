use super::*;

use crate::remote_backend::RemoteShardBackend;

use crate::storage::pks_backend::{CompactValue, StorageBackend};

use std::collections::HashMap;

use std::sync::Arc;



/// MockStorage（与 remote_backend/tests.rs 同款最小实现，独立避免跨测试模块耦合）

struct MemStorage;



impl StorageBackend for MemStorage {

    fn as_any(&self) -> &dyn std::any::Any {

        self

    }

    fn open(&self, _: &std::path::Path) -> PksResult<()> {

        Ok(())

    }

    fn create_table(&self, _: &crate::entity::EntityDef) -> PksResult<()> {

        Ok(())

    }

    fn drop_table(&self, _: &str) -> PksResult<()> {

        Ok(())

    }

    fn insert_binary(&self, _: &str, _: i64, _: &[CompactValue]) -> PksResult<()> {

        Ok(())

    }

    fn get_raw(&self, _: &str, _: i64) -> PksResult<Option<Arc<Vec<u8>>>> {

        Ok(None)

    }

    fn get(&self, _: &str, _: i64) -> PksResult<Option<Arc<crate::storage::pks_backend::Row>>> {

        Ok(None)

    }

    fn update_binary(&self, _: &str, _: i64, _: &[CompactValue]) -> PksResult<()> {

        Ok(())

    }

    fn update(

        &self,

        _: &str,

        _: i64,

        _: HashMap<String, serde_json::Value>,

    ) -> PksResult<()> {

        Ok(())

    }

    fn update_atomic(

        &self,

        _: &str,

        _: i64,

        _: &HashMap<String, serde_json::Value>,

    ) -> PksResult<()> {

        Ok(())

    }

    fn delete_binary(&self, _: &str, _: i64) -> PksResult<()> {

        Ok(())

    }

    fn scan_raw(&self, _: &str) -> PksResult<Vec<(i64, Vec<u8>)>> {

        Ok(Vec::new())

    }

    fn scan(&self, _: &str) -> PksResult<Vec<crate::storage::pks_backend::Row>> {

        Ok(Vec::new())

    }

    fn scan_projected(

        &self,

        _: &str,

        _: &[String],

    ) -> PksResult<Vec<crate::storage::pks_backend::Row>> {

        Ok(Vec::new())

    }

    fn scan_filtered(

        &self,

        _: &str,

        _: &HashMap<String, serde_json::Value>,

    ) -> PksResult<Vec<crate::storage::pks_backend::Row>> {

        Ok(Vec::new())

    }

    fn scan_range(

        &self,

        _: &str,

        _: i64,

        _: i64,

    ) -> PksResult<Vec<crate::storage::pks_backend::Row>> {

        Ok(Vec::new())

    }

    fn count(&self, _: &str) -> PksResult<u64> {

        Ok(0)

    }

    fn flush(&self) -> PksResult<()> {

        Ok(())

    }

    fn begin(&self, _: &str) -> PksResult<crate::storage::pks_backend::Transaction> {

        Ok(crate::storage::pks_backend::Transaction {

            txn_id: String::new(),

            status: crate::storage::pks_backend::TransactionStatus::Active,

            snapshot: HashMap::new(),

            begin_ts: 0,

            commit_ts: None,
            isolation_level: crate::storage::pks_backend::IsolationLevel::default(),

        })

    }

    fn commit(&self, _: &str) -> PksResult<()> {

        Ok(())

    }

    fn rollback(&self, _: &str) -> PksResult<()> {

        Ok(())

    }

}



/// expand_named_to_schema_width：行不存在 → 空 Vec（no-op 短路契约）

#[test]

fn expand_named_ghost_row_returns_empty() {

    let backend = RemoteShardBackend::single_node(Arc::new(MemStorage));

    let updates = HashMap::from([("v".to_string(), serde_json::json!(1))]);

    let out = backend

        .expand_named_to_schema_width("t", 999, &updates)

        .expect("行不存在走 no-op 短路");

    assert!(out.is_empty(), "空 Vec = 无可更新目标（产品契约）");

}

