use super::*;

impl StorageBackend for RemoteShardBackend {
    fn as_any(&self) -> &dyn std::any::Any {
        self.as_any__shell()
    }

    fn open(&self, path: &std::path::Path) -> PksResult<()> {
        self.open__shell(path)
    }

    fn create_table(&self, entity: &EntityDef) -> PksResult<()> {
        self.create_table__shell(entity)
    }

    fn drop_table(&self, table: &str) -> PksResult<()> {
        self.drop_table__shell(table)
    }

    fn insert_binary(&self, table: &str, key: i64, values: &[CompactValue]) -> PksResult<()> {
        self.insert_binary__shell(table, key, values)
    }

    /// 全量替换（PUT 语义）：覆盖已有行。
    ///
    /// 走与 insert 相同的 leader/转发路由。KV 存储中 replace 为幂等覆盖写，
    /// 复用 Insert op_type 经 Raft 复制（apply 时覆盖目标行）；单节点分支显式
    /// 调本地 `replace_binary` 以走 replace_row_impl（允许覆盖已存在主键）。
    fn replace_binary(&self, table: &str, key: i64, values: &[CompactValue]) -> PksResult<()> {
        self.replace_binary__shell(table, key, values)
    }

    /// 批量插入优化：将多行合并为一次 Raft replicate_batch，减少复制延迟
    fn insert_many_with_txn(
        &self,
        table: &str,
        rows: &[(i64, std::collections::HashMap<String, serde_json::Value>)],
        txn_id: Option<&str>,
    ) -> PksResult<()> {
        self.insert_many_with_txn__shell(table, rows, txn_id)
    }

    fn get_raw(&self, table: &str, key: i64) -> PksResult<Option<Arc<Vec<u8>>>> {
        self.get_raw__shell(table, key)
    }

    fn get(&self, table: &str, key: i64) -> PksResult<Option<Arc<Row>>> {
        self.get__shell(table, key)
    }

    fn update_binary(&self, table: &str, key: i64, updates: &[CompactValue]) -> PksResult<()> {
        self.update_binary__shell(table, key, updates)
    }

    fn update(
        &self,
        table: &str,
        key: i64,
        values: HashMap<String, serde_json::Value>,
    ) -> PksResult<()> {
        self.update__shell(table, key, values)
    }

    fn update_atomic(
        &self,
        table: &str,
        key: i64,
        atomic_data: &HashMap<String, serde_json::Value>,
    ) -> PksResult<()> {
        self.update_atomic__shell(table, key, atomic_data)
    }

    fn delete_binary(&self, table: &str, key: i64) -> PksResult<()> {
        self.delete_binary__shell(table, key)
    }

    fn scan_raw(&self, table: &str) -> PksResult<Vec<(i64, Vec<u8>)>> {
        self.scan_raw__shell(table)
    }

    fn scan(&self, table: &str) -> PksResult<Vec<Row>> {
        self.scan__shell(table)
    }

    fn scan_projected(&self, table: &str, fields: &[String]) -> PksResult<Vec<Row>> {
        self.scan_projected__shell(table, fields)
    }

    fn scan_filtered(
        &self,
        table: &str,
        filters: &HashMap<String, serde_json::Value>,
    ) -> PksResult<Vec<Row>> {
        self.scan_filtered__shell(table, filters)
    }

    fn scan_range(&self, table: &str, start: i64, end: i64) -> PksResult<Vec<Row>> {
        self.scan_range__shell(table, start, end)
    }

    fn count(&self, table: &str) -> PksResult<u64> {
        self.count__shell(table)
    }

    fn flush(&self) -> PksResult<()> {
        self.flush__shell()
    }

    fn begin(&self, txn_id: &str) -> PksResult<crate::storage::pks_backend::Transaction> {
        self.begin__shell(txn_id)
    }

    fn commit(&self, txn_id: &str) -> PksResult<()> {
        self.commit__shell(txn_id)
    }

    fn rollback(&self, txn_id: &str) -> PksResult<()> {
        self.rollback__shell(txn_id)
    }

    /// Phase 2: 跨分片 2PC 事务（拆分为 Prepare/DML/Commit 三步）
    ///
    /// - `prepare_two_phase`：并行向所有分片参与者发送 Prepare
    /// - DML 执行由调用方逐条完成（通过 `self.execute()` 自动路由到目标分片）
    /// - `commit_two_phase` / `rollback_two_phase`：向所有参与者发送最终决定
    fn prepare_two_phase(&self, txn_id: &str, ops: &[(String, i64)]) -> PksResult<()> {
        self.prepare_two_phase__shell(txn_id, ops)
    }

    fn commit_two_phase(&self, txn_id: &str) -> PksResult<()> {
        self.commit_two_phase__shell(txn_id)
    }

    fn rollback_two_phase(&self, txn_id: &str) -> PksResult<()> {
        self.rollback_two_phase__shell(txn_id)
    }

    fn needs_two_phase(&self, ops: &[(String, i64)]) -> PksResult<bool> {
        self.needs_two_phase__shell(ops)
    }

    fn inject_entity_graph(&self, graph: Arc<dashmap::DashMap<String, EntityDef>>) {
        self.inject_entity_graph__shell(graph)
    }

    fn table_has_field(&self, table: &str, field: &str) -> bool {
        self.table_has_field__shell(table, field)
    }

    fn list_tables(&self) -> PksResult<Vec<String>> {
        self.list_tables__shell()
    }
}

mod ddl;
mod write;
mod read;
mod admin;
