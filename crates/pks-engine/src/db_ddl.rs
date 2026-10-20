use super::*;
use pks_common::error::PksError;
impl PksDb {
    /// 创建表（注册实体）
    ///
    /// P4.R1：写入实例级 entity_graph + relation_graph，替代全局 registry。
    /// P4.R1 修复：同时持久化 entity_graph 到磁盘，reopen 时恢复。
    /// 查询某 (table, key) 是否注册了 TTL（委托 executor.ttl_manager；供集成测试/运维查询）
    pub fn has_ttl(&self, table: &str, key: i64) -> bool {
        self.executor.ttl_manager.has_ttl(table, key)
    }

    pub fn create_table(&self, entity: EntityDef) -> PksResult<()> {
        // Schema 变更锁：序列化 DDL 操作，防止并发 create/drop 导致
        // entity_graph 与 relation_graph 分歧（register_entity 是组合操作）。
        // 🔍 SLT_LOCK_DIAG=1 开启锁等待诊断（2026-10-08 create.slt 挂死排查）：
        // try_lock 前哨——已被持有时打印等待再走阻塞 lock。背景：runner 是
        // current_thread tokio，同步阻塞（含本锁的阻塞等待）会停摆 timer，
        // `tokio::time::timeout` 60s 对阻塞语句**不生效**（挂死表象的机制）。
        let wait_started = std::time::Instant::now();
        let _schema_guard = if std::env::var("SLT_LOCK_DIAG").is_ok() {
            match self.schema_lock.try_lock() {
                Some(g) => g,
                None => {
                    eprintln!(
                        "SLT_DIAG create_table('{}') schema_lock WAITING",
                        entity.table_name
                    );
                    self.schema_lock.lock()
                }
            }
        } else {
            self.schema_lock.lock()
        };
        let waited = wait_started.elapsed().as_millis();
        if std::env::var("SLT_LOCK_DIAG").is_ok() && waited > 100 {
            eprintln!(
                "SLT_DIAG create_table('{}') acquired after {waited}ms",
                entity.table_name
            );
        }
        // 硬化：表名路径遍历校验（在进入存储层前拦截）。
        // 表名会进入 format!("{}.pax", name) 等路径拼接（见 pax_backend/mod.rs），
        // 含 ../ 或 / 会跨目录读写。PaxBackend::create_table 有同等校验（defense-in-depth）。
        // 用 system 变体：白名单系统表（__mapping_templates/__migration_* 等
        // datafusion 内部 ensure 路径）放行精确表名，其余用户表同规则拒绝
        // `__`/`_pks_` 仿冒前缀——与 PaxBackend::create_table（backend_impl.rs）
        // 的 storage 层校验一致。DSQP 协议面无 CreateTable 操作，此入口仅
        // 内部代码可达，无外部占用系统表名风险。
        crate::protocol::validate::validate_table_name_system(&entity.table_name)?;

        // 自动注入系统全局标识列 _pks_uid（数据湖语义，对用户透明）。
        // 仅当 entity 未定义该字段，且 entity 已有用户业务字段时注入——避免空 entity
        //（如 CSV 导入的 LIMIT 0 schema 探测失败场景）被注入后只剩 _pks_uid，
        // 破坏 storage 层"空 field_names → 保留全部 HashMap 列"的兜底分支。
        // 详见 executor::uid。
        let mut entity = entity;
        let has_user_fields = entity.fields.iter().any(|f| !f.name.starts_with("_pks_"));
        if has_user_fields && !crate::executor::uid::entity_has_uid_field(&entity.fields) {
            entity.fields.push(crate::entity::field::FieldDef {
                name: crate::executor::uid::UID_FIELD.into(),
                field_type: crate::entity::field::FieldType::String,
                primary_key: false,
                nullable: true, // insert 时留空，后台异步回填
                ..Default::default()
            });
        }
        // plan61 P0.2（2026-10-08）：无主键表注入代理主键列 `_pks_seq`——
        // INSERT 的 nopk 分支（next_nopk_keys 高水位分配）会把分配键同步
        // 回填进该列，使代理主键对 SQL 可见（SELECT/WHERE 定位行），完成
        // 「业务键降普通列 + seq:i64 代理主键」模式从 RESP 到 SQL 建表层的
        // 迁移（测量门②已判 2.3%，不扩 trait，收尾即止）。
        // I64 + 尾追加（bitcask V3 列序绑定）；与 _pks_uid/_pks_owner 同款
        // 注入纪律：有用户字段、未重复定义才注入。
        let has_pk = entity.fields.iter().any(|f| f.primary_key);
        if has_user_fields
            && !has_pk
            && !entity.fields.iter().any(|f| f.name == "_pks_seq")
        {
            entity.fields.push(crate::entity::field::FieldDef {
                name: "_pks_seq".into(),
                field_type: crate::entity::field::FieldType::I64,
                primary_key: false,
                nullable: true, // insert 分配后回填；存量行为空
                ..Default::default()
            });
        }
        // 自动注入归属列 _pks_owner（默认行级安全）：hidden（不回显）+
        // zone_map（PAX 块级剪枝）。尾追加（bitcask V3 列序绑定，只加不插中）。
        // 内部表（`__` 前缀，审计/CDC 等）与空 entity 不注入。存量表不回填列
        // （由迁移 API 处理）——读侧按"表无归属列"三档语义处理。
        //
        // 客户端显式声明的 `_pks_owner` 列一律归一化为系统定义（defense-in-depth，
        // B9 的 protocol 层拒绝之外的兜底）：类型/zone_map/hidden/nullable 不受
        // 客户端控制——I64 列会让等值过滤失配、hidden=false 会回显系统列、
        // not-null 会违反 V3 短行"旧行新列位=Null"语义。
        if has_user_fields && !crate::auth::is_internal_table(&entity.table_name) {
            entity
                .fields
                .retain(|f| f.name != crate::auth::OWNER_FIELD);
            entity.fields.push(crate::auth::owner_field_def());
        }

        self.storage.create_table(&entity)?;
        // 实例级注册：entity_graph + relation_graph 同步更新
        crate::entity::register_entity(&self.entity_graph, &self.relation_graph, entity.clone());
        self.register_table_handle(entity.clone());
        self.executor.clear_plan_cache();
        // DDL 变更后联动失效所有缓存（结果缓存 + 过滤计划缓存）
        // F6: 迁移到实例级 cache_manager。
        // 🔴 键修正（2026-09-07 SLT eq_ineq_join 追踪）：缓存 mapping 键是
        // cache_table_key()（`{instance}::{table}` 命名空间，PUT 侧统一），
        // 裸表名与之不匹配 → DDL 后结果缓存永不失效，同名重建表读到旧 schema
        // 的缓存响应（DROP+CREATE 后 SELECT * 仍返回旧列集）。
        self.cache_manager
            .invalidate_on_ddl(&format!("{}::{}", self.executor.instance_id, entity.table_name));
        // DDL bump generation（plan53 §2.1 前置坑填平，2026-10-08）：乐观验证
        // 快照拿 table_generations 当冲突凭据，DDL 改结构不 bump = 凭据失效漏检
        self.executor.bump_generation(&entity.table_name);
        // 持久化 entity_graph 到磁盘（reopen 时恢复）
        crate::executor::entity_persist::save_entity_graph(&self.persist_dir, &self.entity_graph)?;
        // 持久化 per-table AUTO_ID，避免下次启动全表扫描
        // F10: 持久化失败不再静默吞掉（原 let _ 会掩盖磁盘满/权限错误）。
        if let Some(ref dir) = self.persist_dir {
            crate::executor::save_auto_id_to_file(&self.executor, dir).map_err(|e| {
                crate::error::PksError::IoError(format!("failed to persist auto_id.dat: {}", e))
            })?;
        }
        // 🟡-1 修复：DDL 审计失败不阻塞建表，但需可观测（避免合规证据悄悄丢失）。
        if let Err(e) = self.executor.audit_manager.audit(
            "system",
            crate::protocol::audit_log::AuditInput {
                operation: "create_table",
                table: &entity.table_name,
                filters: &std::collections::HashMap::new(),
                result: "success",
                rows_affected: 0,
                trace_id: None,
                ip: None,
                extend: None,
                old_value: None,
                new_value: None,
            },
        ) {
            tracing::error!(error = %e, table = %entity.table_name, "create_table audit write failed, compliance evidence lost");
        }
        Ok(())
    }

    /// 删除表（同时清理内存和持久化）
    ///
    /// P4.R1：删除 entity_graph 和 relation_graph 中的记录，
    /// 同时更新 entity_graph.json，reopen 后不会重现。
    pub fn drop_table(&self, table: &str) -> PksResult<()> {
        // Schema 变更锁：序列化 DDL 操作（与 create_table 互斥）。
        let _schema_guard = self.schema_lock.lock();
        // Bug 修复: 检查表是否存在，删除不存在的表应该返回错误
        if !self.entity_graph.contains_key(table) {
            return Err(crate::error::PksError::TableNotFound(table.to_string()));
        }
        // 不可变表保护（第三层防御）：__audit_log 等表禁止 DROP。
        // 第一层（validate_request）覆盖 DSQP DropTable；此层覆盖公共 API 与分布式回放。
        if crate::protocol::system_tables::is_immutable_table(table) {
            return Err(crate::error::PksError::PermissionDenied(
                pks_common::i18n::msg(
                    "table '{0}' is an immutable system table (append-only); drop is forbidden",
                    &[table],
                ),
            ));
        }

        // 删除 storage 中的表
        self.storage.drop_table(table)?;
        // plan64 切片5：级联清理统计（ANALYZE 快照；残留无害但整洁）
        self.remove_table_stats(table);
        // 删除内存中的 entity 和 relation
        crate::entity::remove_entity(&self.entity_graph, &self.relation_graph, table);
        self.remove_table_handle(table);
        self.executor.clear_plan_cache();
        // DDL 变更后联动失效所有缓存（结果缓存 + 过滤计划缓存）
        // F6: 迁移到实例级 cache_manager。
        // 🔴 键修正（同 create_table 处）：mapping 键带 instance 前缀，须用
        // cache_table_key 才能命中——裸表名失效全部 miss（缓存服务旧 schema）。
        self.cache_manager
            .invalidate_on_ddl(&format!("{}::{}", self.executor.instance_id, table));
        // DDL bump generation（同 create_table 处，plan53 §2.1 前置坑填平）
        self.executor.bump_generation(table);
        // 持久化更新后的 entity_graph（覆盖写入最新快照）
        crate::executor::entity_persist::save_entity_graph(&self.persist_dir, &self.entity_graph)?;
        // 🟡-1 修复：DDL 审计失败不阻塞删表，但需可观测。
        if let Err(e) = self.executor.audit_manager.audit(
            "system",
            crate::protocol::audit_log::AuditInput {
                operation: "drop_table",
                table,
                filters: &std::collections::HashMap::new(),
                result: "success",
                rows_affected: 0,
                trace_id: None,
                ip: None,
                extend: None,
                old_value: None,
                new_value: None,
            },
        ) {
            tracing::error!(error = %e, table = %table, "drop_table audit write failed, compliance evidence lost");
        }
        Ok(())
    }

    /// 清空所有表的 schema（批量重置）
    ///
    /// 用途：
    /// - 测试 tearDown：测试结束后重置实例，避免 schema 残留污染下一个测试
    /// - 实例重置：运维场景下需要清空所有表定义重新初始化
    ///
    /// 注意：此操作不可逆，调用前必须确认不再需要这些 schema。
    /// 仅清理 schema 定义，不清理表数据（数据由 storage 层独立管理）。
    pub fn clear_all_schemas(&self) {
        // Schema 变更锁：序列化 DDL 操作（与 create/drop 互斥）。
        let _schema_guard = self.schema_lock.lock();
        // 清空内存注册表（entity_graph + relation_graph）
        // 清空内存注册表（entity_graph + relation_graph）
        // 不可变表保护（第三层防御）：保留 __audit_log 等不可变系统表的 schema 注册，
        // 否则 clear 后审计表在 entity_graph 中消失、无法被 Select（数据仍在但 schema 丢了）。
        let immutable: Vec<String> = self
            .entity_graph
            .iter()
            .map(|r| r.key().clone())
            .filter(|t| crate::protocol::system_tables::is_immutable_table(t))
            .collect();
        crate::entity::clear_entities(&self.entity_graph, &self.relation_graph);
        // 重建不可变系统表的 schema 注册（数据未动，仅 entity_graph 被清空）
        if !immutable.is_empty() {
            let storage = self.storage.clone();
            for t in &immutable {
                // 🟠-17a.1: 按表名动态取 entity def，而非硬编码 audit_log_entity_def()
                let entity = match t.as_str() {
                    "__audit_log" => crate::protocol::audit_table::audit_log_entity_def(),
                    other => {
                        tracing::warn!(
                            table = other,
                            "clear_all_schemas: unknown immutable system table, rebuild skipped"
                        );
                        continue;
                    }
                };
                // 🟡-17a.2: create_table 失败不再静默吞
                if let Err(e) = storage.create_table(&entity) {
                    tracing::error!(error = %e, table = %t, "clear_all_schemas: immutable system table rebuild failed");
                }
                crate::entity::register_entity(&self.entity_graph, &self.relation_graph, entity);
            }
        }
        self.executor.clear_plan_cache();
        // 清空持久化的 schema 目录
        crate::executor::entity_persist::clear_entity_schemas(&self.persist_dir);
        let _ = self.executor.audit_manager.audit(
            "system",
            crate::protocol::audit_log::AuditInput {
                operation: "clear_all_schemas",
                table: "*",
                filters: &std::collections::HashMap::new(),
                result: "success",
                rows_affected: 0,
                trace_id: None,
                ip: None,
                extend: None,
                old_value: None,
                new_value: None,
            },
        );
    }

    /// 创建视图（2026-09-29，CREATE VIEW 持久化）。
    ///
    /// 仅将视图定义（完整 `CREATE VIEW` 文本）存入 `views` 注册表并落 `views.json`。
    /// 实际视图对象由 DataFusion 会话承载（router 层先 `ctx.sql(create_view_sql)` 注册进
    /// 当前会话 catalog，再调本方法持久化）；PksSessionContext 建会话时据 `views` 重注册，
    /// 使其跨重启可见可查。`schema_lock` 串行化以避免与并发 DDL 竞争持久化文件。
    pub fn create_view(&self, name: &str, sql: &str) -> PksResult<()> {
        let _guard = self.schema_lock.lock();
        self.views.insert(name.to_string(), sql.to_string());
        crate::executor::entity_persist::save_views(&self.persist_dir, &self.views)?;
        Ok(())
    }

    /// 删除视图（持久化同步）。
    pub fn drop_view(&self, name: &str) -> PksResult<()> {
        let _guard = self.schema_lock.lock();
        self.views.remove(name);
        crate::executor::entity_persist::save_views(&self.persist_dir, &self.views)?;
        Ok(())
    }

    /// 登记触发器 DDL 并落 `triggers.json`（G-08 CREATE TRIGGER 持久化）。
    ///
    /// 与 create_view 对称：仅将触发器 DDL 原文存入 `triggers` 注册表并落盘；
    /// 运行期真目录在 router 层（`TRIGGERS` 全局表）。`schema_lock` 串行化。
    pub fn create_trigger(&self, name: &str, ddl: &str) -> PksResult<()> {
        let _guard = self.schema_lock.lock();
        self.triggers.insert(name.to_string(), ddl.to_string());
        crate::executor::entity_persist::save_triggers(&self.persist_dir, &self.triggers)?;
        Ok(())
    }

    /// 移除触发器 DDL 注册并落盘同步（G-08 DROP TRIGGER）。
    pub fn drop_trigger(&self, name: &str) -> PksResult<()> {
        let _guard = self.schema_lock.lock();
        self.triggers.remove(name);
        crate::executor::entity_persist::save_triggers(&self.persist_dir, &self.triggers)?;
        Ok(())
    }

    /// 批量移除触发器 DDL 注册并落盘同步（G-08 DROP TABLE 级联，一次落盘）。
    pub fn drop_triggers(&self, names: &[String]) -> PksResult<()> {
        if names.is_empty() {
            return Ok(());
        }
        let _guard = self.schema_lock.lock();
        for n in names {
            self.triggers.remove(n);
        }
        crate::executor::entity_persist::save_triggers(&self.persist_dir, &self.triggers)?;
        Ok(())
    }

    /// 登记生成列定义并落 `generated_columns.json`（G-10 CREATE TABLE 持久化）。
    ///
    /// 运行期真目录在 router 层（`GENERATED_COLUMNS` 全局表）；本方法维护
    /// PksDb 持久化镜像。空定义直接忽略（不占目录项，不落盘）。
    pub fn register_generated_columns(
        &self,
        table: &str,
        cols: Vec<(String, String)>,
    ) -> PksResult<()> {
        if cols.is_empty() {
            return Ok(());
        }
        let _guard = self.schema_lock.lock();
        self.generated_columns.insert(table.to_string(), cols);
        crate::executor::entity_persist::save_generated_columns(
            &self.persist_dir,
            &self.generated_columns,
        )?;
        Ok(())
    }

    /// 移除某表的生成列定义并落盘同步（G-10 DROP TABLE 级联）。
    /// 表不存在定义时不动文件（幂等）。
    pub fn drop_generated_columns(&self, table: &str) -> PksResult<()> {
        if !self.generated_columns.contains_key(table) {
            return Ok(());
        }
        let _guard = self.schema_lock.lock();
        self.generated_columns.remove(table);
        crate::executor::entity_persist::save_generated_columns(
            &self.persist_dir,
            &self.generated_columns,
        )?;
        Ok(())
    }

    /// OPTIMIZE TABLE（plan61 P0.3-① 用户通道，2026-10-08）：按主键全表重排
    /// 为单一 sorted run——跨批次块重叠压实 + deleted 行物理清除。
    ///
    /// 直通 PaxBackend::recluster_table_by_pk（rotate 强制 + 事务拒绝 + 全局
    /// 重排一体）；非 PaxBackend（分布式 ShardBackend）返回不支持。
    /// 与自动调度器（`start_pk_compactor`）同一收敛点，DDL 是显式触发面。
    /// 返回 (存活行数, 重叠率降幅)。
    pub async fn optimize_table(&self, table: &str) -> PksResult<(usize, f64)> {
        // Arc<dyn>（'static）整体 move 进闭包，内部 downcast_ref 借用——
        // trait 无 as_any_arc，整弧 downcast 不可用，此为标准替代。
        let storage: Arc<dyn crate::storage::pks_backend::StorageBackend> =
            self.storage_handle().clone();
        let probe = |s: &Arc<dyn crate::storage::pks_backend::StorageBackend>| {
            s.as_any()
                .downcast_ref::<crate::storage::pax_backend::PaxBackend>()
                .map(|pax| pax.pk_overlap_ratio(table))
        };
        let Some(before) = probe(&storage) else {
            return Err(PksError::InvalidOperation(
                "OPTIMIZE TABLE requires a PaxBackend storage".into(),
            ));
        };
        let table_owned = table.to_string();
        let run = move || {
            let pax = storage
                .as_any()
                .downcast_ref::<crate::storage::pax_backend::PaxBackend>()
                .ok_or_else(|| {
                    PksError::InvalidOperation(
                        "OPTIMIZE TABLE requires a PaxBackend storage".into(),
                    )
                })?;
            pax.recluster_table_by_pk(&table_owned)
        };
        // recluster 持表锁做全表重建——spawn_blocking 让出执行线程
        let alive = tokio::task::spawn_blocking(run)
            .await
            .map_err(|e| PksError::Internal(format!("optimize join error: {e}")))??;
        // 复用闭包内 backend：重取重叠率（storage 已 move，经 alive 路径外的
        // storage 副本——storage_handle 每 call 可再取）
        let after = probe(self.storage_handle());
        let drop_amt = after.map_or(before, |a| before - a);
        Ok((alive, drop_amt))
    }
}
