use super::*;
impl PksDb {
    /// 执行 DSQP 请求
    pub fn execute(&self, request: &DsqpRequest) -> PksResult<crate::protocol::DsqpResponse> {
        self.executor.execute(request)
    }

    /// 批量执行 DSQP 请求
    pub fn execute_batch(&self, requests: &[DsqpRequest]) -> Vec<crate::protocol::DsqpResponse> {
        self.executor.execute_batch(requests)
    }

    /// 获取缓存统计
    pub fn cache_stats(&self) -> crate::cache::CacheStats {
        // F6: 迁移到实例级 cache_manager
        self.cache_manager.result_stats()
    }

    /// 查询审计日志（倒序，最新在前）。供运维/测试直接访问内置 `__audit_log` 表。
    ///
    /// `limit` 最多返回条数；`table_filter` 为 Some(t) 时只返回目标表相关记录。
    pub fn query_audit_log(
        &self,
        limit: usize,
        table_filter: Option<&str>,
    ) -> Vec<crate::protocol::audit_log::AuditEntry> {
        self.executor
            .audit_manager
            .query_audit_log(limit, table_filter)
    }

    /// 审计日志总条数（= `__audit_log` 表行数）。
    pub fn audit_log_count(&self) -> usize {
        self.executor.audit_manager.audit_log_count()
    }

    /// 诊断用：直接访问 storage 后端（仅供测试/运维排查）。
    #[doc(hidden)]
    pub fn storage_handle(&self) -> &Arc<dyn crate::storage::pks_backend::StorageBackend> {
        &self.storage
    }

    /// 诊断用：直接访问 entity_graph（仅供测试/运维排查）。
    #[doc(hidden)]
    pub fn entity_graph_handle(&self) -> &Arc<dashmap::DashMap<String, crate::entity::EntityDef>> {
        &self.entity_graph
    }

    /// 关系图句柄（plan31 2.3：ER 图页 /api/schema/relations 数据源；
    /// 与 entity_graph_handle 同为诊断/运维只读访问）。
    pub fn relation_graph(&self) -> &Arc<RelationGraph> {
        &self.relation_graph
    }

    /// 清空缓存
    pub fn clear_cache(&self) {
        // F6: 迁移到实例级 cache_manager
        self.cache_manager.clear_all();
    }

    /// 列出本实例已注册的所有实体表名（实例隔离，Plan 6 P6.R19）
    pub fn list_tables(&self) -> Vec<String> {
        self.entity_graph.iter().map(|r| r.key().clone()).collect()
    }

    /// 获取本实例已注册的实体定义（实例隔离，P4.R1）
    ///
    /// 返回 clone 而非 Ref，避免跨 PksDb 边界持有 DashMap 读锁。
    pub fn get_entity(&self, table: &str) -> Option<EntityDef> {
        self.entity_graph.get(table).map(|r| r.clone())
    }

    /// 表存在性快速判定（不 clone EntityDef）。
    /// CTAS 路由的 IF NOT EXISTS 前置短路依赖此门：必须在执行 AS SELECT
    /// **之前**判定，否则 range()/generate_series() 类表函数会在短路判定
    /// 前被整段物化，构成资源耗尽攻击面（DuckDB create_table_as_abort.test
    /// 实锤：range(10^16) 已存在表场景仍物化到冻结）。
    pub fn table_exists(&self, table: &str) -> bool {
        self.entity_graph.contains_key(table)
    }

    /// 获取底层存储后端引用（供基准测试直接测试存储层）
    pub fn storage(&self) -> Arc<dyn StorageBackend> {
        Arc::clone(&self.storage)
    }

    /// 实例的 RoleRegistry（plan31 2.1 管理面用；与 executor/AuthzHook/
    /// state_machine 共享同一份）。
    pub fn role_registry(&self) -> Arc<crate::auth::rbac::RoleRegistry> {
        Arc::clone(&self.role_registry)
    }

    /// 实例的 SQL RLS 策略注册表（CREATE/DROP POLICY 写面；RlsHook 的
    /// SqlRlsGate 读面——与钩子共享同一份实例，DDL 即时生效）。
    pub fn sql_policy_registry(&self) -> Arc<crate::auth::SqlPolicyRegistry> {
        Arc::clone(&self.sql_policy_registry)
    }

    /// P1a 身份组：注册 agent→user 映射（超管专用，写穿内存注册表 +
    /// `__pks_identity_links` 系统表；upsert 语义，首次调用自动建表）。
    /// 语义详见 [`crate::auth::identity_group`] 模块文档。
    pub fn link_identity(&self, agent_id: &str, user_id: &str) -> PksResult<()> {
        crate::auth::identity_group::link_identity(
            self.storage().as_ref(),
            &self.entity_graph(),
            &crate::auth::identity_group::global_registry(),
            agent_id,
            user_id,
        )?;
        // 组变更影响全部受保护表的行可见性——精确值缓存按主体+表键控，
        // 不含组维度，必须整体失效（否则旧组结果被后续查询命中）。
        self.cache_manager.clear_results();
        Ok(())
    }

    /// P1a 身份组：解除映射（超管专用，内存 + 系统表行删除；幂等）。
    pub fn unlink_identity(&self, agent_id: &str) -> PksResult<()> {
        crate::auth::identity_group::unlink_identity(
            self.storage().as_ref(),
            &crate::auth::identity_group::global_registry(),
            agent_id,
        )?;
        self.cache_manager.clear_results();
        Ok(())
    }

    /// plan38 S2：设置 link 属性（超管 DML，写穿内存 + `__pks_identity_attrs`）。
    /// 保留键 validity_start/validity_end = 委派时间窗（Unix 秒）。
    pub fn set_identity_attr(
        &self,
        agent_id: &str,
        attr_key: &str,
        attr_value: &str,
    ) -> PksResult<()> {
        crate::auth::identity_group::set_identity_attr(
            self.storage().as_ref(),
            &self.entity_graph(),
            &crate::auth::identity_group::global_registry(),
            agent_id,
            attr_key,
            attr_value,
        )?;
        self.cache_manager.clear_results();
        Ok(())
    }

    /// plan38 S2：删除 link 属性（超管 DML；窗口删除 = 回到永久有效）。
    pub fn clear_identity_attr(&self, agent_id: &str, attr_key: &str) -> PksResult<()> {
        crate::auth::identity_group::clear_identity_attr(
            self.storage().as_ref(),
            &crate::auth::identity_group::global_registry(),
            agent_id,
            attr_key,
        )?;
        self.cache_manager.clear_results();
        Ok(())
    }

    /// 获取插件注册中心引用（Plan 6）
    pub fn registry(&self) -> Arc<PluginRegistry> {
        Arc::clone(&self.registry)
    }

    /// 获取实体注册表引用（供测试和 executor 共享）
    pub fn entity_graph(&self) -> Arc<dashmap::DashMap<String, EntityDef>> {
        Arc::clone(&self.entity_graph)
    }

    /// 尝试把 `table` 标记为"正在后台本地化"。返回 true 表示抢占成功（应由调用方
    /// spawn 复制任务），false 表示已有复制任务在进行（应跳过，防重复 spawn）。
    ///
    /// 配对 [`finish_localizing`] 在复制结束（成功/失败）后调用以释放标记。
    /// 标记存进程内存（非持久化）：进程重启后自然清空，无需恢复。
    pub fn try_start_localizing(&self, table: &str) -> bool {
        self.localizing.insert(table.to_string())
    }

    /// 释放 `table` 的"正在本地化"标记。复制任务结束（成功/失败）后必须调用。
    pub fn finish_localizing(&self, table: &str) {
        self.localizing.remove(table);
    }

    /// 手动刷盘（KV 刷盘 + 向量索引持久化）
    pub fn flush(&self) -> PksResult<()> {
        self.storage.flush()?;
        #[cfg(feature = "vector-search")]
        vector_persist::save_vector_stores(&self.persist_dir, &self.executor)?;
        // BATCH-42-🔴-1：学习态与向量索引同窗口落盘（宪法红线 4）
        learning_persist::save_learning_state(&self.persist_dir, &self.executor);
        Ok(())
    }
}
