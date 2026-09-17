//! 工具模块 - 通用辅助函数
//!
//! 职责：
//! 1. 过滤条件解析
//! 2. 复合查询检测
//! 3. JOIN 表检测
//!
//! 设计原则：
//! - 纯函数：无副作用，输入 → 输出
//! - 可复用：被多个模块调用

use super::DsqpExecutor;
use crate::entity::EntityDef;
use crate::protocol::DsqpRequest;
use dashmap::DashMap;
use serde_json::Value;
use std::collections::HashMap;

/// 独立函数：提取单表过滤条件（不需要实例，但需要 entity_graph 判定表名归属）
pub fn extract_table_filters(
    filters: &HashMap<String, Value>,
    table: &str,
    entity_graph: &DashMap<String, EntityDef>,
) -> HashMap<String, Value> {
    // 1. 多表格式：filters 以表名为 key
    match filters.get(table) {
        Some(Value::Object(map)) => map.iter().map(|(k, v)| (k.clone(), v.clone())).collect(),
        _ => {
            // 2. 单表格式：filters 以字段名为 key
            filters
                .iter()
                .filter(|(k, v)| {
                    *k != table
                        && !k.starts_with('$')
                        && !(entity_graph.contains_key(*k) && v.is_object())
                })
                .map(|(k, v)| (k.clone(), v.clone()))
                .collect()
        }
    }
}

/// 独立函数：检测是否包含复合查询条件（不需要实例）
pub fn has_compound_filters(filters: &HashMap<String, Value>) -> bool {
    filters
        .keys()
        .any(|k| k == "$or" || k == "$and" || k == "$not" || k == "$nor")
}

impl DsqpExecutor {
    /// 实例方法：提取单表过滤条件
    ///
    /// 🔴-17.4 修复：RLS 错误不再静默吞掉——`apply_rls_filters` 返回 `Err` 表示
    /// 当前 Principal 越权（传入不属于本租户的 tenant_id），此时必须向上传播
    /// `Err` 拒绝请求，而不是回退到"不带 RLS 条件"的全租户可见 filters。
    /// 原实现只 `tracing::warn!` 然后继续返回不带 RLS 的 filters，等于绕过了
    /// 跨租户隔离——攻击者传一个非法 tenant_id 即可让查询退化为全租户可见。
    pub fn extract_table_filters(
        &self,
        filters: &HashMap<String, Value>,
        table: &str,
    ) -> crate::error::PksResult<HashMap<String, Value>> {
        let mut extracted = extract_table_filters(filters, table, &self.entity_graph);
        // L2 RLS：按当前 Principal.tenant_id 注入行过滤条件（越权拒绝）。
        // 无 principal / 表未启用 RLS / 超管 → apply_rls_filters 返回 Ok(false) 跳过。
        crate::auth::apply_rls_filters(&mut extracted, table, &self.rls_config)?;
        // 默认行级安全（归属过滤）：strip-then-inject——递归剥离客户端对
        // `_pks_owner` 的所有引用（含 $or/$and 嵌套）后注入当前主体等值条件。
        // 内部表 / off 档 / 超管 → Ok(false) 跳过；受保护表无 principal → 拒绝。
        // 覆盖所有走本方法的读路径（Select/复合/Join/Aggregate/PITR/PK 短路/GSI）
        // 以及 update.rs/delete.rs 的写前扫描。
        crate::auth::apply_owner_read_filter(
            &mut extracted,
            table,
            self.entity_graph
                .get(table)
                .is_some_and(|e| crate::auth::has_owner_field(&e.fields)),
        )?;
        Ok(extracted)
    }

    /// 实例方法：检测是否包含复合查询条件
    pub fn has_compound_filters(&self, filters: &HashMap<String, Value>) -> bool {
        has_compound_filters(filters)
    }

    /// 实例方法：检测是否需要 JOIN（跨表查询）
    pub fn detect_join_tables(&self, req: &DsqpRequest) -> Vec<String> {
        let mut join_tables = Vec::new();

        // 1. 从 filters 中检测非主表
        for key in req.filters.keys() {
            if key != &req.table && !key.starts_with('$') && self.get_entity(key).is_some() {
                join_tables.push(key.clone());
            }
        }

        // 2. 从 fields 中检测非主表
        for key in req.fields.keys() {
            if key != &req.table && !join_tables.contains(key) {
                join_tables.push(key.clone());
            }
        }

        join_tables
    }

    /// 清理向量索引中指定文档
    pub(super) fn remove_vector_index(&self, table: &str, key: i64) {
        #[cfg(not(feature = "vector-search"))]
        {
            let _ = (table, key);
        }
        #[cfg(feature = "vector-search")]
        {
            // B130: 锁失败时记录 error，而非静默忽略导致索引残留
            let mut stores = match self.vector_stores().write() {
                Ok(s) => s,
                Err(e) => {
                    tracing::error!(
                        error = %e,
                        table,
                        key,
                        "B130: vector_stores write lock poisoned; index cleanup not executed (index remnants remain)"
                    );
                    return;
                }
            };
            // 清理主表索引
            if let Some(vs) = stores.get_mut(table) {
                vs.lock().remove(key as u64);
            }
            // A86: 清理多向量字段索引（table::field 格式）
            let prefix = format!("{}::", table);
            for (store_key, vs) in stores.iter_mut() {
                if store_key.starts_with(&prefix) {
                    vs.lock().remove(key as u64);
                }
            }
        }
    }

    /// 清理文本索引中指定文档
    pub(super) fn remove_text_index(&self, table: &str, key: i64) {
        #[cfg(not(feature = "fulltext"))]
        {
            let _ = (table, key);
        }
        #[cfg(feature = "fulltext")]
        {
            // B130: 锁中毒必须记录，否则索引残留无告警
            let mut indexes = match self.text_indexes().write() {
                Ok(s) => s,
                Err(e) => {
                    tracing::error!(error = ?e, table = table, "B130: text_indexes write lock poisoned; text-index cleanup not executed");
                    return;
                }
            };
            if let Some(idx) = indexes.get_mut(table) {
                idx.remove_doc(key as u64);
            }
        }
    }

    /// 重建索引（向量 + 文本）
    ///
    /// 更新操作后需要重建索引，因为字段值可能已变化。
    /// 如果更新了 embed 标记的文本字段但未提供 $vector，自动重新嵌入。
    pub(super) fn rebuild_indexes(
        &self,
        table: &str,
        key: i64,
        data: &mut HashMap<String, Value>,
    ) -> crate::error::PksResult<()> {
        // 如果 data 中没有 $vector，但包含 embed 字段，自动重新嵌入
        if !data.contains_key("$vector") {
            self.auto_embed_if_needed(table, data);
        }
        // 重建向量索引
        #[cfg(feature = "vector-search")]
        self.index_vector_if_present(table, key, data)?;
        // 重建文本索引
        self.index_text_if_present(table, key, data);
        Ok(())
    }

    /// 自动嵌入：根据 schema embed 标记或全局配置生成向量
    ///
    /// 优先从 schema 读取 embed: true 的字段，
    /// 若无 schema 配置则回退到全局 embed 常见字段。
    /// 嵌入结果写入 data["$vector"]。
    pub(super) fn auto_embed_if_needed(&self, table: &str, data: &mut HashMap<String, Value>) {
        #[cfg(not(feature = "ai-native"))]
        {
            let _ = (table, data);
        }
        #[cfg(feature = "ai-native")]
        {
            if data.contains_key("$vector") {
                return;
            }

            // 优先从 schema 读取 embed: true 的字段
            let embed_field_names: Vec<String> = self
                .get_entity(table)
                .map(|e| e.embed_fields().iter().map(|f| f.name.clone()).collect())
                .unwrap_or_default();

            let text = if !embed_field_names.is_empty() {
                // schema 配置了 embed 字段：取第一个非空值
                embed_field_names
                    .iter()
                    .find_map(|f| data.get(f).and_then(|v| v.as_str()))
            } else {
                // 无 schema 配置：检查全局 embed 是否启用；
                // 兜底字段序来自 EmbedConfig.target_fields（空清单 = 默认序，
                // plan23 接线；此前为硬编码清单，配置字段不可达）
                self.embed_config()
                    .read()
                    .ok()
                    .filter(|c| c.enabled)
                    .and_then(|c| {
                        c.effective_target_fields()
                            .iter()
                            .find_map(|f| data.get(*f).and_then(|v| v.as_str()))
                    })
            };

            if let Some(text) = text
                && !text.is_empty()
                && let Ok(mgr) = self.embed_manager().read()
            {
                match mgr.try_embed(text) {
                    Ok(embedding) => {
                        data.insert(
                            "$vector".into(),
                            Value::Array(
                                embedding
                                    .into_iter()
                                    .map(|f| serde_json::json!(f))
                                    .collect(),
                            ),
                        );
                    }
                    Err(e) => {
                        tracing::error!(error = %e, "auto-embed failed, skipping $vector write");
                    }
                }
            }
        }
    }
}

// ────────────────── 覆盖测试（独立纯函数面）──────────────────

#[cfg(test)]
mod utils_tests {
    use super::*;
    use serde_json::json;

    fn graph() -> DashMap<String, EntityDef> {
        DashMap::new()
    }

    /// 单表格式：字段名为 key 全保留
    #[test]
    fn extract_single_table_format() {
        let mut filters = HashMap::new();
        filters.insert("age".to_string(), json!(30));
        filters.insert("name".to_string(), json!("bob"));
        let out = extract_table_filters(&filters, "users", &graph());
        assert_eq!(out.len(), 2);
    }

    /// 多表格式：filters[table] 为 Object 时取内层
    #[test]
    fn extract_multi_table_format() {
        let mut filters = HashMap::new();
        let mut inner = HashMap::new();
        inner.insert("age".to_string(), json!(30));
        filters.insert("users".to_string(), json!({"age": 30}));
        filters.insert("orders".to_string(), json!({"id": 1}));
        let out = extract_table_filters(&filters, "users", &graph());
        assert_eq!(out.get("age"), Some(&json!(30)), "只取 users 内层");
        assert!(!out.contains_key("orders"));
    }

    /// $ 操作符前缀键排除
    #[test]
    fn extract_excludes_dollar_keys() {
        let mut filters = HashMap::new();
        filters.insert("$or".to_string(), json!([]));
        filters.insert("age".to_string(), json!(1));
        let out = extract_table_filters(&filters, "t", &graph());
        assert!(!out.contains_key("$or"));
        assert!(out.contains_key("age"));
    }

    /// 已知表名（entity_graph 内）且值为 Object 的键不进单表 filters
    #[test]
    fn extract_excludes_known_table_objects() {
        let g = graph();
        g.insert("orders".into(), EntityDef::default());
        let mut filters = HashMap::new();
        filters.insert("orders".to_string(), json!({"x": 1}));
        filters.insert("age".to_string(), json!(5));
        let out = extract_table_filters(&filters, "users", &g);
        // 查 users 时 orders 是表名键不进（留给 join 路径）
        assert!(!out.contains_key("orders"), "orders 在 graph 且值是 Object");
        assert!(out.contains_key("age"));
    }

    /// has_compound_filters 四操作符
    #[test]
    fn compound_filter_detection() {
        for key in ["$or", "$and", "$not", "$nor"] {
            let mut f = HashMap::new();
            f.insert(key.to_string(), json!([]));
            assert!(has_compound_filters(&f), "{key} 应检出");
        }
        let mut plain = HashMap::new();
        plain.insert("age".to_string(), json!(1));
        assert!(!has_compound_filters(&plain));
    }
}
