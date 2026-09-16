//! DROP TABLE 操作实现 — 安全检查 + 级联清理。
//!
//! 从 `paper_ops/mod.rs` 拆分（B67/铁律 15），将 drop_table 相关的 4 个方法
//! （前置校验 / 依赖检查 / 级联清理 / 主入口）独立到本文件。

use crate::error::PksResult;
use crate::protocol::{DsqpErrorCode, DsqpRequest, DsqpResponse, DsqpSuggestion};
use serde_json::json;
use std::collections::HashMap;

impl crate::executor::DsqpExecutor {
    /// B62: 校验删除前置条件（表名非空、表存在、数据量确认）。
    ///
    /// 返回 `Ok(row_count)` 表示通过；返回 `Err(response)` 表示校验失败，
    /// 调用方应直接返回该错误响应。
    // DsqpResponse 是协议层响应结构体（聚合 data/error/suggestion 等字段），
    // 按业务语义不可拆分；Box 化会污染所有 Err 构造点，收益不抵成本。
    #[allow(clippy::result_large_err)]
    fn validate_drop_preconditions(&self, req: &DsqpRequest) -> Result<u64, DsqpResponse> {
        let table = &req.table;

        if table.is_empty() {
            return Err(DsqpResponse {
                status: "error".into(),
                data: vec![],
                total: Some(0),
                operation: "drop_table".into(),
                table: String::new(),
                error: Some("table name must not be empty".into()),
                error_code: Some(DsqpErrorCode::TableNotFound),
                ..Default::default()
            });
        }

        if self.entity_graph.get(table).is_none() {
            return Err(DsqpResponse {
                status: "error".into(),
                data: vec![],
                total: Some(0),
                operation: "drop_table".into(),
                table: table.clone(),
                error: Some(format!("table '{}' not found; cannot delete", table)),
                error_code: Some(DsqpErrorCode::TableNotFound),
                ..Default::default()
            });
        }

        let row_count = self.storage.count(table).unwrap_or(0);

        Ok(row_count)
    }

    /// B62: 收集通过 relation_graph 引用目标表的其他表名列表。
    fn check_drop_dependencies(&self, table: &str) -> Vec<String> {
        let adj = self.relation_graph.adjacency.read();
        adj.iter()
            .filter(|(src, _)| src.as_str() != table)
            .filter(|&(_, edges)| edges.iter().any(|e| e.target_table == table))
            .map(|(src, _)| src.clone())
            .collect()
    }

    /// B62: 级联清理目标表关联的各类索引（向量/文本/去重）。
    fn cascade_cleanup_indexes(&self, table: &str) {
        #[cfg(feature = "vector-search")]
        if let Ok(mut vs) = self.vector_stores.write() {
            vs.remove(table);
        }
        #[cfg(feature = "fulltext")]
        if let Ok(mut ti) = self.text_indexes.write() {
            ti.remove(table);
        }
        if let Ok(mut di) = self.dedup_indexes.write() {
            di.remove(table);
        }
        // 🟡-18.18 修复：清理 built_indices 中该表的空间索引缓存。
        // 原实现遗漏此清理——drop+recreate 后仍服务陈旧 R-Tree。
        // key 格式为 "table::column"，清理所有以 "table::" 为前缀的条目。
        //（built_indices 字段本体在 spatial feature 门下，此清理与其对称）
        #[cfg(feature = "spatial")]
        if let Ok(mut bi) = self.built_indices.write() {
            let prefix = format!("{}::", table);
            bi.retain(|key, _| !key.starts_with(&prefix));
        }
        // G4 配套：GSI 级联清理。GSI 条目无法按表反查，整体清空（实例级
        // 缓存，ensure_global_secondary_index 按表标记自动重建）；同时
        // 清除该表初始化标记，防 drop+recreate 同名表后跳过重建。
        self.gsi.write().clear_all_for_drop(table);
    }

    /// 删除表（DROP TABLE）— 带安全检查
    ///
    /// 三层安全检查：
    /// 1. 表存在性检查：表不存在则返回 TableNotFound
    /// 2. 依赖检查：其他表通过 relation_graph 引用本表时拒绝删除
    /// 3. 意图闸门（dispatch.rs check_intent_gate）：毁灭性操作需 meta.why + pending + token 确认
    pub fn execute_drop_table(&self, req: &DsqpRequest) -> PksResult<DsqpResponse> {
        let table = &req.table;

        // B62: 校验前置条件（空表名/表存在/数据量确认）
        let row_count = match self.validate_drop_preconditions(req) {
            Ok(n) => n,
            Err(resp) => return Ok(resp),
        };

        // B62: 检查关系依赖
        let dependents = self.check_drop_dependencies(table);

        if !dependents.is_empty() {
            return Ok(DsqpResponse {
                status: "error".into(),
                data: vec![],
                total: Some(dependents.len() as u64),
                operation: "drop_table".into(),
                table: table.clone(),
                error: Some(format!(
                    "table '{}' is referenced by: {}; delete these relationship definitions first",
                    table,
                    dependents.join(", ")
                )),
                error_code: Some(DsqpErrorCode::TableNotFound),
                suggestion: Some(DsqpSuggestion {
                    message: format!("dependency must be removed first: {} → {}", dependents.join(", "), table),
                    corrected_query: None,
                }),
                ..Default::default()
            });
        }

        // B62: 执行删除 + 级联清理索引
        self.storage.drop_table(table)?;
        // F-new: remove_entity 已同时清理 entity_graph + relation_graph，
        // 原先额外的 self.entity_graph.remove(table) 冗余，已移除。
        crate::entity::remove_entity(&self.entity_graph, &self.relation_graph, table);
        // F-new: 与 PksDb::drop_table 行为对齐 —— DDL 后联动失效所有缓存。
        // 原先仅清实例级 plan_cache，删表后该表旧查询结果仍可能命中。
        // F6: 迁移到实例级 cache_manager（原全局 crate::cache::* 已移除）
        self.clear_plan_cache();
        self.cache_manager.invalidate_on_ddl(table);
        self.cascade_cleanup_indexes(table);

        // F-new: 持久化 schema 快照，否则重启后 entity_graph.json 仍含已删表 → 幽灵表重现。
        // saga_journal_dir 由 PksDb::from_components 注入 persist_dir（二者同源），复用为 schema 目录。
        // save_entity_graph 已是原子写（F3），失败时传播错误，与 PksDb::drop_table 行为一致。
        crate::executor::entity_persist::save_entity_graph(
            &self.saga_journal_dir,
            &self.entity_graph,
        )?;

        // BUG-NEW-B FIX: 清理被删表的向量索引 .pksv 文件，防止重启后幽灵索引重现
        // 删除 {dir}/vectors/{table}__*.pksv（复用 save_vector_stores 的 CWE-22 路径校验）
        if let Err(e) = self.cleanup_vector_index_files(table) {
            tracing::warn!("failed to delete vector index files of table {}: {}", table, e);
        }

        let mut result = HashMap::new();
        result.insert("table".into(), json!(table));
        result.insert("dropped".into(), json!(true));
        result.insert("rows_deleted".into(), json!(row_count));

        Ok(DsqpResponse {
            status: "success".into(),
            data: vec![result],
            total: Some(1),
            operation: "drop_table".into(),
            table: table.clone(),
            error: None,
            error_code: None,
            ..Default::default()
        })
    }

    /// 清理被删表的向量索引文件，防止重启后幽灵索引重现。
    ///
    /// 删除 {dir}/vectors/{table}__*.pksv 文件，复用 save_vector_stores 的 CWE-22 路径校验。
    /// table 名需通过路径穿越检查：不含 / \ .. \0 等危险字符。
    #[allow(clippy::cognitive_complexity)]
    fn cleanup_vector_index_files(&self, table: &str) -> PksResult<()> {
        // CWE-22 路径穿越校验：确保表名安全
        if table.is_empty()
            || table.contains('/')
            || table.contains('\\')
            || table.contains("..")
            || table.contains('\0')
        {
            return Err(crate::error::PksError::IoError(format!(
                "refusing to delete vector index: table name contains dangerous characters '{}'",
                table
            )));
        }

        let persist_dir = match &self.saga_journal_dir {
            Some(dir) => dir,
            None => return Ok(()), // 内存模式，无向量索引文件
        };

        let vec_dir = persist_dir.join("vectors");
        if !vec_dir.exists() {
            return Ok(()); // 向量目录不存在，无需清理
        }

        // 构造文件名前缀：table__*
        let prefix = format!("{}__", table.replace("::", "__"));
        // 默认向量字段（vector_field=None / Some("$vector")）的文件名为 table.pksv（无 __ 分隔符）
        let exact_default = format!("{}.pksv", table.replace("::", "__"));

        // 读取目录并删除匹配的文件
        let entries = std::fs::read_dir(&vec_dir)?;
        let mut deleted_count = 0;

        for entry in entries.flatten() {
            let path = entry.path();
            if let Some(file_name) = path.file_name().and_then(|s| s.to_str()) {
                // 匹配命名向量字段（table__field.pksv）或默认向量字段（table.pksv）
                let matches = file_name == exact_default
                    || (file_name.starts_with(&prefix) && file_name.ends_with(".pksv"));
                if matches {
                    // 二次安全检查：防止目录遍历攻击
                    if file_name.contains('/')
                        || file_name.contains('\\')
                        || file_name.contains("..")
                        || file_name.contains('\0')
                    {
                        tracing::warn!("skipping suspicious vector file (contains path characters): {}", file_name);
                        continue;
                    }

                    match std::fs::remove_file(&path) {
                        Ok(()) => {
                            deleted_count += 1;
                            tracing::debug!("deleting vector index file: {}", path.display());
                        }
                        Err(e) => {
                            tracing::warn!("failed to delete vector index file: {} - {}", path.display(), e);
                        }
                    }
                }
            }
        }

        if deleted_count > 0 {
            tracing::info!("table {}: deleted {} vector index files", table, deleted_count);
        }

        Ok(())
    }
}

#[cfg(test)]
mod drop_table_route_tests {
    use crate::protocol::operation::DsqpOperation;
    use crate::protocol::DsqpRequest;
    use crate::DsqpExecutor;
    use pks_common::entity::{
        AccessLevel, EntityDef, FieldDef, FieldType, RelationDef, register_entity,
    };
    use serde_json::json;
    use std::collections::HashMap;
    use std::sync::Arc;

    fn executor() -> DsqpExecutor {
        let storage = Arc::new(
            pks_bitcask::bitcask_backend::BitcaskBackend::open_memory().unwrap(),
        );
        DsqpExecutor::new(storage).with_authorizer(Arc::new(
            crate::auth::rbac::RbacAuthorizer::new(Arc::new(
                crate::auth::rbac::RoleRegistry::default(),
            )),
        ))
    }

    fn entity(name: &str) -> EntityDef {
        EntityDef {
            table_name: name.into(),
            fields: vec![FieldDef {
                name: "id".into(),
                field_type: FieldType::I64,
                primary_key: true,
                ..Default::default()
            }],
            ..Default::default()
        }
    }

    fn drop_req(table: &str) -> DsqpRequest {
        DsqpRequest {
            operation: DsqpOperation::DropTable,
            table: table.into(),
            via: HashMap::new(),
            data: json!({}),
            ..Default::default()
        }
    }

    fn as_admin<F, T>(e: &DsqpExecutor, f: F) -> T
    where
        F: FnOnce(&DsqpExecutor) -> T,
    {
        crate::auth::principal_context::scope_with_auth_sync(
            Some(crate::auth::Principal::super_admin("root")),
            None,
            || f(e),
        )
    }

    fn setup_table(e: &DsqpExecutor, name: &str) {
        let def = entity(name);
        register_entity(&e.entity_graph, &e.relation_graph, def.clone());
        let _ = e.storage.create_table(&def);
    }

    #[test]
    fn drop_empty_name_rejected() {
        let e = executor();
        as_admin(&e, |e| {
            let resp = e.execute_drop_table(&drop_req("")).unwrap();
            assert_eq!(resp.status, "error");
            assert!(resp.error.unwrap().contains("not be empty"));
        })
    }

    #[test]
    fn drop_unknown_table_rejected() {
        let e = executor();
        as_admin(&e, |e| {
            let resp = e.execute_drop_table(&drop_req("ghost")).unwrap();
            assert_eq!(resp.status, "error");
            assert!(resp.error.unwrap().contains("not found"));
        })
    }

    #[test]
    fn drop_existing_table_succeeds_and_cleans_registry() {
        let e = executor();
        as_admin(&e, |e| {
            setup_table(e, "gone");
            let resp = e.execute_drop_table(&drop_req("gone")).unwrap();
            assert_eq!(resp.status, "success", "{:?}", resp.error);
            assert!(resp.data[0].get("dropped").and_then(|v| v.as_bool()) == Some(true));
            // entity_graph 同步清理（remove_entity）；
            // storage 层 namespace 数据由 GC 异步回收（backend scan.rs 注释明示），
            // list_tables 可能仍含已删表——不在此断言
            assert!(e.entity_graph.get("gone").is_none(), "schema 注册表已清");
        })
    }

    #[test]
    fn drop_referenced_table_rejected_with_dependency_list() {
        let e = executor();
        as_admin(&e, |e| {
            setup_table(e, "parent");
            setup_table(e, "child");
            // child.relations → parent（ForeignKey 依赖）
            let mut child = entity("child");
            child.relations.insert(
                "ref".into(),
                RelationDef {
                    target_table: "parent".into(),
                    key: "pid".into(),
                    target_key: "id".into(),
                    access: AccessLevel::Auto,
                },
            );
            register_entity(&e.entity_graph, &e.relation_graph, child);

            let resp = e.execute_drop_table(&drop_req("parent")).unwrap();
            assert_eq!(resp.status, "error");
            let err = resp.error.unwrap();
            assert!(err.contains("child"), "错误消息列依赖方: {err}");
            // suggestion 提示先删关系
            assert!(resp.suggestion.is_some(), "附纠正建议");
            // 被引用表仍在
            assert!(e.entity_graph.get("parent").is_some());
        })
    }

    #[test]
    fn drop_row_count_reported() {
        let e = executor();
        as_admin(&e, |e| {
            setup_table(e, "cnt");
            for i in 1..=3i64 {
                let _ = e.storage.replace_binary(
                    "cnt",
                    i,
                    &[pks_common::value::CompactValue::I64(i)],
                );
            }
            let resp = e.execute_drop_table(&drop_req("cnt")).unwrap();
            let rows = resp.data[0].get("rows_deleted").and_then(|v| v.as_i64());
            assert_eq!(rows, Some(3), "报告删除行数");
        })
    }
}
