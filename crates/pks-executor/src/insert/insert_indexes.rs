//! INSERT 二级索引面（自 insert.rs 1:1 下沉）：索引存在性 / 重建 / UID 回填 / 全文索引钩子。

/// 插入模块 - 负责处理 Insert 和 Upsert 操作
///
/// 职责：
/// 1. 数据验证和转换
/// 2. 自动生成主键（ID）
/// 3. 调用存储后端写入数据
/// 4. 触发自动索引（向量/文本）
///
/// 设计原则：
/// - 单一职责：只负责写入，不关心查询
/// - 自动化：ID 生成和索引自动完成
use super::DsqpExecutor;
use crate::error::{PksError, PksResult};
use crate::protocol::{DsqpRequest, DsqpResponse};
#[cfg(feature = "fulltext")]
use crate::storage::bm25::TextPostingIndex;
use serde_json::{Value, json};
use std::collections::HashMap;

impl DsqpExecutor {

    /// 表是否有辅助索引（向量/全文/embed）。
    /// CR-2026-09-06-A4：RwLock 中毒 unwrap 改恢复策略（同文件 index_rebuild_lock
    /// 的 map_err 先例）——索引存在性探测失败不应 panic 整个请求路径，按"无索引"
    /// 降级会让索引路径漏同步，故恢复锁数据后继续判断（临界区只有 HashMap 查找，
    /// 无不变量需要修复）。
    pub(crate) fn table_has_secondary_indexes(&self, table: &str) -> bool {
        #[cfg(feature = "vector-search")]
        let has_vec = self
            .vector_stores()
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .contains_key(table);
        #[cfg(not(feature = "vector-search"))]
        let has_vec = false;
        #[cfg(feature = "fulltext")]
        let has_text = {
            // 旧逻辑只用 text_indexes().contains_key(table) 判"是否需建全文索引"，
            // 造成鸡生蛋悖论：纯文本表首次插入时索引尚不存在 → 永远不触发建索引
            // → 该表全文检索静默恒空（数据在、检索丢）。改为"schema 含文本列 或 索引已存在"
            // 双信号，与 restart 重建（rebuild_text_indexes_on_recover）判据一致。
            let existing = self
                .text_indexes()
                .read()
                .map(|i| i.contains_key(table))
                .unwrap_or(false);
            let schema_text = self
                .get_entity(table)
                .map(|e| {
                    e.fields
                        .iter()
                        .any(|f| crate::utils::TEXT_INDEX_FIELDS.contains(&f.name.as_str()))
                })
                .unwrap_or(false);
            existing || schema_text
        };
        #[cfg(not(feature = "fulltext"))]
        let has_text = false;
        let has_embed = self
            .get_entity(table)
            .map(|e| !e.embed_fields().is_empty())
            .unwrap_or(false);
        has_vec || has_text || has_embed
    }

    /// 持索引重建写锁，批量重建向量/全文/GSI 索引。
    pub(crate) fn rebuild_insert_secondary_indexes(
        &self,
        req: &DsqpRequest,
        batch_refs: &[(i64, HashMap<String, Value>)],
    ) -> PksResult<()> {
        let _index_write_guard = self
            .index_rebuild_lock
            .write()
            .map_err(|e| PksError::Internal(format!("failed to acquire index-rebuild write lock: {}", e)))?;
        // BATCH-49a（plan49 Task 1）：向量索引改批量分组——写锁获取 O(行×字段)→O(字段)，
        // 提取/元数据与逐条版同源语义等价（见 index_ops.rs index_vectors_batch）。
        #[cfg(feature = "vector-search")]
        self.index_vectors_batch(&req.table, batch_refs)?;
        for (key, values) in batch_refs {
            self.index_text_if_present(&req.table, *key, values);
            if let Some(row) = self.storage.get(&req.table, *key)? {
                self.gsi_update(&req.table, &row);
            }
        }
        // G4 配套：写路径已维护 GSI，标记已初始化防 ensure 全表重建重复压入
        self.gsi_mark_initialized(&req.table);
        Ok(())
    }

    /// 异步回填 _pks_uid（有 tokio runtime 时 spawn_blocking，否则同步执行）。
    pub(crate) fn spawn_insert_uid_backfill(
        &self,
        req: &DsqpRequest,
        batch_refs: &[(i64, HashMap<String, Value>)],
    ) {
        let entity_has_uid = self
            .get_entity(&req.table)
            .map(|e| crate::executor::uid::entity_has_uid_field(&e.fields))
            .unwrap_or(false);
        if !entity_has_uid {
            return;
        }
        // B49（幽灵行根治）：uid 回填默认【同线程串行】——异步 spawn_blocking
        // 的读行→写回之间隔着 tokio 池调度窗口，期间 DROP+重建会把旧行值
        // 写进新表（幽灵行；SLT index/delete 万行语料实证，bfOFF 对照全绿，
        // 归因链见 docs/audit/BATCH-49.md）。串行后 get→update 在同一语句
        // 临界区内完成，窗口不存在。env=async 保留旧行为供压测对照。
        // PKS_UID_BACKFILL=off 把回填串行化为同线程
        // 执行，用于隔离异步回填竞态（SLT index/delete 漏删排查）。
        if let Ok(v) = std::env::var("PKS_UID_BACKFILL")
            && v.eq_ignore_ascii_case("off")
        {
            let keys: Vec<i64> = batch_refs.iter().map(|(k, _)| *k).collect();
            let storage = std::sync::Arc::clone(&self.storage);
            let gen_now = storage.table_generation(&req.table);
            crate::executor::uid::backfill_uids(storage, req.table.clone(), keys, gen_now);
            return;
        }
        let keys: Vec<i64> = batch_refs.iter().map(|(k, _)| *k).collect();
        let storage = std::sync::Arc::clone(&self.storage);
        let table = req.table.clone();
        // B49 架构级：spawn 前记录表代际，任务写回前校验（uid.rs）——
        // 代际已变（DROP/重建）= 任务读行快照属旧世界，整体放弃。
        let generation = storage.table_generation(&table);
        // B49 终版：默认【同线程串行】——实测异步+代际校验仍回潮
        // （u64 代际比较在"检查→写回"之间仍有微窗口；串行则窗口物理不存在）。
        // =async 保留异步路径（带代际防护）供压测对照。
        // ⚠️ BATCH-53 修复：此处分支曾整体接反——默认走 spawn_blocking 异步、
        // 而 =async 走同步直调（B49 终版重构 5f66e2bbb 落地即反，注释与代码
        // 相反两个月无人触发：无测试引用该 env，默认路径语料全跑异步）。
        // 现按契约修正：默认串行，仅显式 =async 才 spawn_blocking。
        let async_mode = std::env::var("PKS_UID_BACKFILL")
            .map(|v| v.eq_ignore_ascii_case("async"))
            .unwrap_or(false);
        if async_mode {
            match tokio::runtime::Handle::try_current() {
                Ok(handle) => {
                    handle.spawn_blocking(move || {
                        crate::executor::uid::backfill_uids(storage, table, keys, generation);
                    });
                }
                Err(_) => {
                    crate::executor::uid::backfill_uids(storage, table, keys, generation);
                }
            }
        } else {
            crate::executor::uid::backfill_uids(storage, table, keys, generation);
        }
    }
}
