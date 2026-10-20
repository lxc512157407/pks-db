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

/// 全文索引取文本的候选字段（优先级即数组顺序）。
///
/// ⚠️ 单一事实来源：在线插入（`index_text_if_present`）与重启重建
/// （`rebuild_text_indexes_on_recover`）必须共用同一份清单，否则会出现
/// "插入时按 A 建索引、重启后按 B 重建" 的语义漂移（检索结果前后不一致）。
/// G-18：升为 pub + lib.rs re-export——SQL DDL 层（FULLTEXT 约束注册）
/// 据此判定声明列是否有真索引在背后（pks-datafusion/plugin 引用同一清单）。
pub const TEXT_INDEX_FIELDS: &[&str] =
    &["$text", "content", "text", "body", "description", "title"];

/// 独立函数：提取单表过滤条件（不需要实例，但需要 entity_graph 判定表名归属）
pub fn extract_table_filters(
    filters: &HashMap<String, Value>,
    table: &str,
    entity_graph: &DashMap<String, EntityDef>,
) -> HashMap<String, Value> {
    // 复合逻辑键（$or/$and/$not/$nor）：必须原样保留。
    // 修复（2026-10-03）：原 `!k.starts_with('$')` 把它们当"系统键"剥掉，
    // 复合谓词 DELETE/SELECT 的 filters 沦为空 → 触发"提供了却解析不出"拒绝
    // （或 router 层吞错转 DF 兜底后静默零删）。存储层 scan_filtered /
    // row_matches_filters 对逻辑键有专门求值分支（eval_filter_op_logical），
    // $ 前缀里只有这四个是过滤语义——其余（$req 级系统键）仍剥。
    const LOGICAL_KEYS: [&str; 4] = ["$or", "$and", "$not", "$nor"];
    // 0. 点号跨表键归一化（BATCH-106）：文档 docs/dsqp.md §3.3 的
    //    `{"orders.amount": cond}` / 自动推断产出的点号形态，在协议层不被拆分；
    //    若按字面字段名下传，主表扫描对缺失字段按 SQL 语义判 false → JOIN
    //    静默空集。这里按 entity_graph 判定表前缀，归一回多表格式
    //    `{orders: {amount: cond}}`（执行器原生契约）。
    //    D6 判别：点号前缀同时是**当前表字段**（嵌套 JSON 路径，如
    //    `address.city`）时不拆，保留原串交存储层按嵌套路径处理。
    let normalized = normalize_dotted_filter_keys(filters, table, entity_graph);
    let filters = &normalized;
    // 1. 多表格式：filters 以表名为 key
    match filters.get(table) {
        Some(Value::Object(map)) => map.iter().map(|(k, v)| (k.clone(), v.clone())).collect(),
        _ => {
            // 2. 单表格式：filters 以字段名为 key
            filters
                .iter()
                .filter(|(k, v)| {
                    *k != table
                        && (LOGICAL_KEYS.contains(&k.as_str()) || !k.starts_with('$'))
                        && !(entity_graph.contains_key(*k) && v.is_object())
                })
                .map(|(k, v)| (k.clone(), v.clone()))
                .collect()
        }
    }
}

/// 点号跨表键归一化（BATCH-106）：
/// `{"orders.amount": cond}` → `{"orders": {"amount": cond}}`，与已存在的
/// `{"orders": {...}}` 同表对象合并。三个条件同时成立才拆：
/// 1. 前缀是已注册实体表（entity_graph 命中）；
/// 2. 前缀不是**当前表**的字段名——嵌套 JSON 路径（D6，如 `address.city`）
///    保留原串，交存储层按嵌套路径求值；
/// 3. 前缀非空且字段部分非空。
fn normalize_dotted_filter_keys(
    filters: &HashMap<String, Value>,
    table: &str,
    entity_graph: &DashMap<String, EntityDef>,
) -> HashMap<String, Value> {
    let mut out: HashMap<String, Value> = HashMap::with_capacity(filters.len());
    let mut nested: HashMap<String, serde_json::Map<String, Value>> = HashMap::new();
    for (key, value) in filters {
        if let Some(dot) = key.find('.') {
            let (prefix, rest) = key.split_at(dot);
            let field = &rest[1..];
            let is_current_table_field = entity_graph
                .get(table)
                .is_some_and(|e| e.fields.iter().any(|f| f.name == prefix));
            if !prefix.is_empty()
                && !field.is_empty()
                && !is_current_table_field
                && entity_graph.contains_key(prefix)
            {
                nested
                    .entry(prefix.to_string())
                    .or_default()
                    .insert(field.to_string(), value.clone());
                continue;
            }
        }
        out.insert(key.clone(), value.clone());
    }
    for (t, obj) in nested {
        match out.remove(&t) {
            Some(Value::Object(mut existing)) => {
                for (k, v) in obj {
                    existing.insert(k, v);
                }
                out.insert(t, Value::Object(existing));
            }
            Some(other) => {
                // 同表键已是非对象形态（畸形输入：表名键携带标量值，如
                // {"orders": 5} + {"orders.amount": ...}）：保留原值，点号
                // 键不静默覆盖标量。行为选择（BATCH-106）：非对象表键在下
                // 游 extract 分支 2 会被当字段名过滤掉（值非 Object 不满足
                // 分支 1），点号条件同样不生效——即整组畸形输入不下传任何
                // 跨表条件，宁可空过滤也不猜测语义（fail-safe 方向：对
                // SELECT 是"不过滤多返回"，对 DELETE/UPDATE 由空过滤护栏
                // 显式拒绝）。
                out.insert(t, other);
            }
            None => {
                out.insert(t, Value::Object(obj));
            }
        }
    }
    out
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
                continue;
            }
            // 1b. 点号跨表过滤（BATCH-106，文档 §3.3）：`{"orders.amount": ...}`
            //     的语义是"按关联表条件过滤"，即使 select 不投影目标表也需要
            //     JOIN（否则过滤被丢弃/空集）。前缀须为已注册实体且非主表。
            if let Some(dot) = key.find('.') {
                let prefix = &key[..dot];
                if !prefix.is_empty()
                    && prefix != req.table
                    && self.get_entity(prefix).is_some()
                    && !join_tables.iter().any(|t| t.as_str() == prefix)
                {
                    join_tables.push(prefix.to_string());
                }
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
            self.auto_embed_if_needed(table, data)?;
        }
        // 重建向量索引
        #[cfg(feature = "vector-search")]
        self.index_vector_if_present(table, key, data)?;
        // 重建文本索引
        self.index_text_if_present(table, key, data);
        Ok(())
    }

    /// 崩溃/重启恢复：以耐久存储行为权威真值重建全文（BM25）内存索引。
    ///
    /// 背景（AI 原生一致性）：全文索引是纯内存结构、零持久化，进程重启后索引为空
    /// 而数据行仍在 → 全文检索静默返回空集（用户无感的漏召回，比报错更危险）。
    /// 文本列是 schema 字段、随行耐久落盘，故可在打开时从已提交行完整重建。
    ///
    /// ⚠️ 与向量索引的关键区别：向量（`$vector`）**不随行落盘**——耐久写路径
    /// `values_to_compact`/`hashmap_to_row` 只投影 schema 字段，`$vector` 非 schema
    /// 列即被丢弃。因此向量**不能**用同一手法重建，仍依赖 `.pksv` 回放（见
    /// `db_construct::recover_from_disk` 处的局限说明）。
    ///
    /// 成本约束：只扫描 schema 含文本列的表（其余整表跳过），单表失败仅记日志、
    /// 不阻塞启动（与 F9/F10 哲学一致）。
    pub fn rebuild_text_indexes_on_recover(&self) {
        #[cfg(feature = "fulltext")]
        {
            let tables: Vec<String> = self
                .entity_graph
                .iter()
                .map(|e| e.value().table_name.clone())
                .collect();
            for table in tables {
                // 仅当 schema 含文本列时才扫描——避免对无文本列的表做无谓全表扫描。
                let has_text_field = self
                    .get_entity(&table)
                    .map(|e| {
                        e.fields
                            .iter()
                            .any(|f| TEXT_INDEX_FIELDS.contains(&f.name.as_str()))
                    })
                    .unwrap_or(false);
                if !has_text_field {
                    continue;
                }
                // 分布式形态下 storage 可能在远端/未就绪，scan 失败即跳过。
                let rows = match self.storage.scan(&table) {
                    Ok(r) => r,
                    Err(e) => {
                        tracing::debug!(
                            table = %table,
                            error = %e,
                            "recover: skipping fulltext index rebuild (scan failed)"
                        );
                        continue;
                    }
                };
                if rows.is_empty() {
                    continue;
                }
                self.rebuild_text_index_for_table(&table, &rows);
            }
        }
    }

    /// 崩溃/重启恢复：以耐久存储行为权威真值重建向量（HNSW）内存索引。
    ///
    /// 背景（AI 原生一致性，选项 A 终态，见 `docs/design/vector-durability.md`）：
    /// 向量随行耐久落盘于 `Row.system_values` 系统列通道，故进程重启后可直接从已提交
    /// 行完整重建 HNSW——`.pksv` 退居可选"索引检查点加速"，不再是正确性依赖。
    /// （早期因行里没有 `$vector`，从行重建向量的逻辑曾失败；A 终态后该逻辑重新成立。）
    ///
    /// 手法与 [`Self::rebuild_text_indexes_on_recover`] 同构：扫描含向量系统列的行、
    /// 按字段分组（每 store 持写锁一次，与在线 `index_vectors_batch` 一致）、
    /// 单表/单行失败仅记日志、不阻塞启动。
    pub fn rebuild_vector_indexes_on_recover(&self) {
        #[cfg(feature = "vector-search")]
        {
            use crate::storage::vector::VectorStore;
            use parking_lot::Mutex as PLMutex;
            use pks_common::value::{is_vector_system_column, CompactValue};
            use std::sync::Arc;

            let tables: Vec<String> = self
                .entity_graph
                .iter()
                .map(|e| e.value().table_name.clone())
                .collect();
            for table in tables {
                // 分布式形态下 storage 可能在远端/未就绪，scan 失败即跳过。
                let rows = match self.storage.scan(&table) {
                    Ok(r) => r,
                    Err(e) => {
                        tracing::debug!(
                            table = %table,
                            error = %e,
                            "recover: skipping vector index rebuild (scan failed)"
                        );
                        continue;
                    }
                };
                if rows.is_empty() {
                    continue;
                }
                // 按向量系统列字段分组收集 (key, vector)
                let mut groups: HashMap<String, Vec<(i64, Vec<f32>)>> = HashMap::new();
                for row in &rows {
                    for (name, val) in &row.system_values {
                        if !is_vector_system_column(name) {
                            continue;
                        }
                        if let CompactValue::Vector(v) = val {
                            groups
                                .entry(name.clone())
                                .or_default()
                                .push((row.key, v.to_vec()));
                        }
                    }
                }
                if groups.is_empty() {
                    continue;
                }
                let mut stores = match self.vector_stores().write() {
                    Ok(s) => s,
                    Err(e) => {
                        tracing::error!(
                            error = %e,
                            "recover: vector_stores write lock poisoned, skipping vector index rebuild"
                        );
                        return;
                    }
                };
                for (field_name, items) in groups {
                    let dim = items[0].1.len();
                    let store_key = Self::vector_store_key(&table, Some(&field_name));
                    // 以耐久行为权威真值：整体替换为全新 store 再重建（幂等）。
                    // 与 rebuild_text_index_for_table 的 `insert(new)` 同构——若仅用
                    // `entry().or_insert_with()`，则 `.pksv` 检查点（flush/drop 时落盘）
                    // 与"从行重建"叠加：同一 key 被索引两份 → top-k 返回重复条目、
                    // 召回虚高、删除的向量幽灵复活。行是唯一真相源，重建必须**覆盖**
                    // 而非**追加**（.pksv 仅作可选检查点加速，见 vector-durability.md §6.4）。
                    stores.insert(
                        store_key.clone(),
                        Arc::new(PLMutex::new(VectorStore::new_featured(dim))),
                    );
                    let store = stores.get(&store_key).expect("just inserted above");
                    let mut s = store.lock();
                    let expected = s.dim();
                    for (key, vector) in items {
                        if expected != vector.len() {
                            tracing::warn!(
                                table = %table,
                                field = %field_name,
                                key = key,
                                expected = expected,
                                actual = vector.len(),
                                "recover: vector dimension mismatch, skipping"
                            );
                            continue;
                        }
                        if !s.insert(key as u64, vector, None) {
                            tracing::warn!(
                                table = %table,
                                field = %field_name,
                                key = key,
                                "recover: vector insert failed (contains NaN/Inf), skipping"
                            );
                            continue;
                        }
                    }
                }
            }
        }
    }

    #[cfg(feature = "fulltext")]
    fn rebuild_text_index_for_table(
        &self,
        table: &str,
        rows: &[crate::storage::pks_backend::Row],
    ) {
        let mut indexes = match self.text_indexes().write() {
            Ok(i) => i,
            Err(e) => {
                tracing::error!(
                    error = %e,
                    "recover: text_indexes write lock poisoned, skipping fulltext index rebuild"
                );
                return;
            }
        };
        // 先整体替换为新索引（幂等：杜绝重复条目/幽灵文档），再按当前行权威重建。
        indexes.insert(table.to_string(), crate::storage::bm25::TextPostingIndex::new());
        let Some(index) = indexes.get_mut(table) else {
            return;
        };
        for row in rows {
            let text = row.iter().find_map(|(k, v)| {
                if TEXT_INDEX_FIELDS.contains(&k) {
                    v.as_str().filter(|s| !s.is_empty())
                } else {
                    None
                }
            });
            if let Some(text) = text {
                index.insert_doc(row.key as u64, text);
            }
        }
    }

    /// 自动嵌入：根据 schema embed 标记或全局配置生成向量
    ///
    /// 优先从 schema 读取 embed: true 的字段，
    /// 若无 schema 配置则回退到全局 embed 常见字段。
    /// 嵌入结果写入 data["$vector"]。
    pub(super) fn auto_embed_if_needed(
        &self,
        table: &str,
        data: &mut HashMap<String, Value>,
    ) -> crate::error::PksResult<()> {
        #[cfg(not(feature = "ai-native"))]
        {
            let _ = (table, data);
            return Ok(());
        }
        #[cfg(feature = "ai-native")]
        {
            if data.contains_key("$vector") {
                return Ok(());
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

            let Some(text) = text.filter(|t| !t.is_empty()) else {
                return Ok(());
            };
            let Ok(mgr) = self.embed_manager().read() else {
                return Err(crate::error::PksError::Internal(
                    "embed_manager lock poisoned during auto-embed".to_string(),
                ));
            };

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
                    Ok(())
                }
                Err(e) => {
                    // 默认 fail-fast：嵌入失败则整条 insert/update 失败回滚，
                    // 保证 SQL 行与向量在同一事务边界内一致（项目对外承诺的核心卖点）。
                    // best_effort=true 时降级为「行照常、向量留空」（仅批量导入用）。
                    let best_effort = self
                        .embed_config()
                        .read()
                        .ok()
                        .map(|c| c.best_effort)
                        .unwrap_or(false);
                    if best_effort {
                        tracing::warn!(
                            error = %e,
                            "auto-embed failed; best_effort mode enabled — skipping $vector write, row inserted without vector"
                        );
                        Ok(())
                    } else {
                        Err(crate::error::PksError::Internal(format!(
                            "auto-embed failed; SQL row and vector must stay atomic (set embed best_effort=true to tolerate): {e}"
                        )))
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

    /// $ 键分两类（2026-10-03 语义修正）：逻辑键（$or/$and/$not/$nor）**保留**
    /// ——存储层 scan_filtered/row_matches_filters 有专门求值分支，剥掉会让
    /// 复合谓词 DELETE 沦为空 filters（SLT delete_mixed 实锤：混合谓词被
    /// 升级路径吞掉/静默零删）；非逻辑 $ 键（系统键）仍排除。
    #[test]
    fn extract_keeps_logical_dollar_keys_excludes_others() {
        let mut filters = HashMap::new();
        filters.insert("$or".to_string(), json!([]));
        filters.insert("$req".to_string(), json!("sys"));
        filters.insert("age".to_string(), json!(1));
        let out = extract_table_filters(&filters, "t", &graph());
        assert!(out.contains_key("$or"), "逻辑键 $or 必须保留（复合谓词求值依赖）");
        assert!(!out.contains_key("$req"), "非逻辑 $ 键仍排除");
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

    /// BATCH-106：点号跨表键归一回多表格式；主表提取不得收到字面点号键
    #[test]
    fn extract_dotted_table_key_normalized() {
        let g = graph();
        g.insert("users".into(), EntityDef::default());
        g.insert("orders".into(), EntityDef::default());
        let mut filters = HashMap::new();
        filters.insert("orders.amount".to_string(), json!({"$gte": 100}));
        filters.insert("age".to_string(), json!(20));
        let main = extract_table_filters(&filters, "users", &g);
        assert_eq!(main.get("age"), Some(&json!(20)));
        assert!(
            !main.contains_key("orders.amount"),
            "点号键不得按字面字段名下传主表（会静默空集）: {main:?}"
        );
        assert!(!main.contains_key("orders"), "关联表过滤不得应用于主表: {main:?}");
        let target = extract_table_filters(&filters, "orders", &g);
        assert_eq!(
            target.get("amount"),
            Some(&json!({"$gte": 100})),
            "目标表应收到归一化后的过滤: {target:?}"
        );
    }

    /// BATCH-106/D6：点号前缀是当前表字段（嵌套 JSON 路径）→ 保留原串不拆
    #[test]
    fn extract_dotted_nested_json_path_not_split() {
        let g = graph();
        let users = EntityDef {
            table_name: "users".to_string(),
            fields: vec![crate::entity::FieldDef {
                name: "address".to_string(),
                field_type: crate::entity::FieldType::Json,
                ..Default::default()
            }],
            ..Default::default()
        };
        g.insert("users".into(), users);
        // 同名表存在也不得拆：D6（当前表字段优先）先于表名判定
        g.insert("address".into(), EntityDef::default());
        let mut filters = HashMap::new();
        filters.insert("address.city".to_string(), json!("北京"));
        let out = extract_table_filters(&filters, "users", &g);
        assert_eq!(
            out.get("address.city"),
            Some(&json!("北京")),
            "嵌套 JSON 路径应保留原串: {out:?}"
        );
        assert!(!out.contains_key("address"), "不得误拆成表对象: {out:?}");
    }

    /// BATCH-106：点号键与已有多表对象合并（同表多条件）
    #[test]
    fn extract_dotted_key_merges_with_table_object() {
        let g = graph();
        g.insert("orders".into(), EntityDef::default());
        let mut filters = HashMap::new();
        filters.insert("orders".to_string(), json!({"status": "paid"}));
        filters.insert("orders.amount".to_string(), json!({"$gte": 100}));
        let out = extract_table_filters(&filters, "orders", &g);
        assert_eq!(out.get("status"), Some(&json!("paid")));
        assert_eq!(out.get("amount"), Some(&json!({"$gte": 100})));
    }

    /// BATCH-106 交叉验证补钉：表名键为非对象（畸形输入）时保留原值，
    /// 点号键不覆盖——整组不生效（fail-safe：不猜测语义）。
    #[test]
    fn extract_dotted_key_vs_non_object_table_key_keeps_scalar() {
        let g = graph();
        g.insert("orders".into(), EntityDef::default());
        let mut filters = HashMap::new();
        filters.insert("orders".to_string(), json!(5));
        filters.insert("orders.amount".to_string(), json!({"$gte": 100}));
        let out = extract_table_filters(&filters, "users", &g);
        assert_eq!(out.get("orders"), Some(&json!(5)), "原标量保留");
        assert!(
            !out.contains_key("amount"),
            "点号条件不得拼进非对象表键: {out:?}"
        );
        let target = extract_table_filters(&filters, "orders", &g);
        assert!(
            !target.contains_key("amount"),
            "目标表同样不接收（畸形组整体不生效）: {target:?}"
        );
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

#[cfg(all(test, feature = "fulltext"))]
mod rebuild_text_index_recover_tests {
    use crate::protocol::{DsqpOperation, DsqpRequest};
    use crate::DsqpExecutor;
    use pks_auth::{Principal, principal_context::scope_with_auth_sync};
    use serde_json::json;
    use std::sync::Arc;

    fn make_db() -> DsqpExecutor {
        let storage = Arc::new(
            pks_bitcask::bitcask_backend::BitcaskBackend::open_memory().expect("open memory"),
        );
        DsqpExecutor::new(storage)
            .with_admin_enabled(true)
            .with_authorizer(Arc::new(crate::auth::rbac::RbacAuthorizer::new(Arc::new(
                crate::auth::RoleRegistry::default(),
            ))))
    }

    fn create_table(db: &DsqpExecutor) {
        let req = DsqpRequest {
            operation: DsqpOperation::Admin,
            table: "docs".into(),
            action: Some("create_table".into()),
            data: json!({
                "table_name": "docs",
                "fields": [
                    {"name": "id", "field_type": "i64", "primary_key": true},
                    {"name": "content", "field_type": "string"}
                ]
            }),
            ..Default::default()
        };
        scope_with_auth_sync(Some(Principal::super_admin("rt")), None, || db.execute(&req))
            .expect("create table");
    }

    fn insert_docs(db: &DsqpExecutor) {
        let rows = vec![
            json!({"id": 1i64, "content": "rust database performance tuning"}),
            json!({"id": 2i64, "content": "vector index hnsw nearest neighbor search"}),
            json!({"id": 3i64, "content": "rust async tokio runtime scheduler"}),
        ];
        let req = DsqpRequest {
            operation: DsqpOperation::Insert,
            table: "docs".into(),
            data: serde_json::Value::Array(rows),
            ..Default::default()
        };
        scope_with_auth_sync(Some(Principal::super_admin("rt")), None, || db.execute(&req))
            .expect("insert");
    }

    fn search_total(db: &DsqpExecutor, q: &str) -> usize {
        let req = DsqpRequest {
            table: "docs".into(),
            query_text: Some(q.into()),
            top_k: Some(10),
            ..Default::default()
        };
        db.execute_text_search(&req).expect("search").total.unwrap_or(0) as usize
    }

    #[test]
    fn rebuild_restores_fulltext_after_in_memory_loss() {
        let db = make_db();
        create_table(&db);
        insert_docs(&db);

        // 在线索引生效：应能检索到含 "rust" 的文档
        assert!(
            search_total(&db, "rust") >= 2,
            "在线索引应命中 >=2 条含 rust 的文档"
        );

        // 模拟"重启后内存全文索引丢失"：清空内存索引
        {
            let mut idx = db.text_indexes().write().expect("lock");
            idx.clear();
        }
        assert_eq!(
            search_total(&db, "rust"),
            0,
            "清空内存索引后全文检索应命中 0（证明索引确实被清）"
        );

        // 关键：以耐久存储行为权威真值重建全文索引
        db.rebuild_text_indexes_on_recover();

        // 重建后必须恢复全文检索能力（证明从耐久行重建成功，而非幽灵操作）
        assert!(
            search_total(&db, "rust") >= 2,
            "rebuild_text_indexes_on_recover 后必须恢复 rust 检索，实际: {}",
            search_total(&db, "rust")
        );
        assert!(
            search_total(&db, "hnsw") >= 1,
            "rebuild_text_indexes_on_recover 后必须恢复 hnsw 检索，实际: {}",
            search_total(&db, "hnsw")
        );
    }
}
