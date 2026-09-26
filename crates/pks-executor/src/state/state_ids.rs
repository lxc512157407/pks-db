use super::*;
impl DsqpExecutor {
    /// 生成下一个全局 txn_id（实例方法，Plan 4 Phase 2：替代进程级 TXN_ID_COUNTER）。
    ///
    /// - 分布式模式且 HLC 已初始化：使用 HLC 时钟（plans/分布式.md §三-3.4）
    /// - 其他情况：使用实例级 AtomicU64 计数器（单实例内单调递增，零开销）
    pub(crate) fn next_txn_id(&self) -> u64 {
        #[cfg(feature = "distributed")]
        if let Some(hlc) = crate::executor::DISTRIBUTED_HLC.get() {
            return hlc.now().encode();
        }
        self.txn_id_counter.fetch_add(1, Ordering::SeqCst)
    }

    /// 🟡-2: 为指定表获取下一个 auto_id（per-table 计数器）。
    ///
    /// 首次为某表调用时，自动创建从 1 开始的计数器。
    /// 与全局 `_pks_uid` 独立：`_pks_uid` 管全局唯一（数据湖语义），
    /// `id` 管物理定位（单表内唯一即可）。
    pub fn next_auto_id(&self, table: &str) -> u64 {
        let entry = self
            .auto_id_table
            .entry(table.to_string())
            .or_insert_with(|| AtomicU64::new(1));
        entry.fetch_add(1, Ordering::SeqCst)
    }

    /// 🟡-2: 为指定表恢复 auto_id 计数器（recover_from_disk 调用）。
    ///
    /// 将指定表的计数器推过已存在最大 id + 1，避免重启后 id 冲突覆盖。
    pub fn recover_auto_id_for_table(&self, table: &str, max_existing: u64) {
        let entry = self
            .auto_id_table
            .entry(table.to_string())
            .or_insert_with(|| AtomicU64::new(1));
        entry.fetch_max(max_existing.saturating_add(1), Ordering::SeqCst);
    }

    /// 注入 CDC 管理器（构造器模式，Phase 4 变更数据捕获）
    #[cfg(feature = "distributed")]
    pub fn with_cdc_manager(
        mut self,
        cdc_manager: Option<Arc<crate::distributed::cdc::DistributedCdcManager>>,
    ) -> Self {
        self.cdc_manager = cdc_manager;
        self
    }

    /// 生成实例级表缓存键，隔离全局查询缓存中的同名表（Plan 4 多实例安全）
    ///
    /// 格式：`{instance_id}::{table}`，确保不同 DsqpExecutor 实例的同名表缓存互不污染。
    pub(crate) fn cache_table_key(&self, table: &str) -> String {
        format!("{}::{}", self.instance_id, table)
    }

    #[doc(hidden)]
    pub fn get_entity(
        &self,
        table: &str,
    ) -> Option<dashmap::mapref::one::Ref<'_, String, EntityDef>> {
        self.entity_graph.get(table)
    }

    /// 获取事务开始时间映射的引用
    /// 铁律 17 §4：#[doc(hidden)] pub 暴露给集成测试（TTL 超时路径测试需注入旧时间戳）
    #[doc(hidden)]
    pub fn txn_start_times(&self) -> &RwLock<HashMap<String, std::time::Instant>> {
        &self.txn_start_times
    }

    /// 获取已终结事务登记的引用（plan41 §11.20 幂等契约）
    pub(crate) fn txn_finalized(&self) -> &RwLock<HashMap<String, std::time::Instant>> {
        &self.txn_finalized
    }

    /// 获取 TransQL 引擎的 RwLock 引用
    #[cfg(feature = "vector-search")]
    pub fn transql_engine(&self) -> &RwLock<crate::storage::vector::transql::TransqlEngine> {
        &self.learning_state.transql.engine
    }

    /// 获取 WorkloadTuner 的引用
    #[cfg(feature = "vector-search")]
    pub(crate) fn workload_tuner(
        &self,
    ) -> &crate::storage::vector::self_learning::workload::WorkloadTuner {
        &self.learning_state.workload.tuner
    }
}
