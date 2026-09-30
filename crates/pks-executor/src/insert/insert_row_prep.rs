//! 行准备与 PK 唯一性（自 insert_main.rs 1:1 下沉）：prepare_row/ensure_pk/heal_auto_id。

//! INSERT 主链（自 insert.rs 1:1 下沉）：execute_insert / prepare_row / PK 唯一 / auto_id 愈合 / 批持久化。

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


    /// 检查主键是否重复（显式事务先查工作集，再查存储）。
    ///
    /// B8（归属章 key 碰撞覆写）：现有行属于他人时，错误文案区分两种情况——
    /// 他人行 → 统一 DENY_OR_MISSING（不泄露行存在性/归属细节）；
    /// 自己的行 → 保留 Duplicate 文案（用户本来就能看到自己的行，提示可操作）。
    pub(crate) fn ensure_pk_unique(&self, req: &DsqpRequest, pk_name: &str, key: i64) -> PksResult<()> {
        // OCC 工作集：显式事务先查工作集（自己已 Insert 的 key 算重复），
        // 再查存储（已提交的 PK）。两者都没重复才放行。
        if let Some(txn_id) = req.transaction_id()
            && self.workspace_has_pending_insert(txn_id, &req.table, key)
        {
            return Err(PksError::DuplicateKey(format!(
                "Duplicate primary key '{}': key {} already exists in this transaction",
                pk_name, key
            )));
        }
        if let Some(existing_row) = self.storage.get(&req.table, key)? {
            if std::env::var("B48_PROBE").is_ok() {
                eprintln!("B48-DUP table={} key={} cells={:?}", req.table, key, &existing_row.values.iter().take(3).collect::<Vec<_>>());
            }
            // 归属覆写判定（B8）：受保护表 + 过滤模式下，现有行 owner ≠ 当前
            // 主体 → 按行级拒绝统一文案（fail-closed 到 DENY_OR_MISSING 语义，
            // 防止"Duplicate primary key"泄露他人行存在性）。
            if crate::auth::rls_mode() != crate::auth::RlsMode::Off
                && let Some(p) = crate::auth::current_principal()
                && !p.is_super_admin()
                && crate::auth::has_owner_field(
                    &self
                        .get_entity(&req.table)
                        .map(|e| e.fields.clone())
                        .unwrap_or_default(),
                )
            {
                let row_owner = existing_row
                    .get(crate::auth::OWNER_FIELD)
                    .and_then(|v| match v {
                        crate::storage::pks_backend::CompactValue::SmallStr(s) => {
                            Some(s.as_str().to_string())
                        }
                        crate::storage::pks_backend::CompactValue::String(s) => Some(s.clone()),
                        _ => None,
                    });
                // 组判定（P1a）：现有行 owner ∈ 当前主体身份组 → 组内碰撞
                // （同组 = 同用户 = 自己的数据）→ 落到 Duplicate 提示性错误；
                // 跨组或不匹配/孤儿行 → DENY_OR_MISSING（防存在性预言机）。
                let group = crate::auth::identity_group::global_registry().owners_of(&p);
                if !row_owner
                    .as_deref()
                    .is_some_and(|ro| group.iter().any(|e| e == ro))
                {
                    return Err(PksError::PermissionDenied(
                        crate::auth::DENY_OR_MISSING.into(),
                    ));
                }
            }
            return Err(PksError::DuplicateKey(format!(
                "Duplicate primary key '{}': key {} already exists",
                pk_name, key
            )));
        }
        Ok(())
    }

    /// F1 自愈（testhub e2e 20260904）：auto_id 计数器与存储实际键位脱节时
    /// （硬杀/崩溃重启后从 stale auto_id.dat 恢复，counter < WAL 重放回来的既有行 key），
    /// 扫表取实际 max(key) 推高计数器（fetch_max 单调：并发自愈/与正常推进互不回退）
    /// 并立即持久化 auto_id.dat（防下次重启重演）。返回 true = 已修复可重试。
    ///
    /// 撞键是罕见事件（仅崩溃恢复后首几次 insert），一次性 scan 代价可接受——
    /// 与 recover_from_disk 无 auto_id 文件时的启动扫描同型（engine lib.rs 同模式）。
    /// 落盘失败仅 warn：内存计数器已修复，落盘只影响下次重启起点，不阻断本次写入。
    pub(crate) fn heal_auto_id_on_collision(&self, table: &str) -> Option<i64> {
        let rows = match self.storage.scan(table) {
            Ok(r) => r,
            Err(e) => {
                tracing::warn!(table = %table, error = %e, "auto_id collision heal: scan for max key failed");
                return None;
            }
        };
        let max_key = rows.iter().map(|r| r.key).max().unwrap_or(0) as u64;
        self.recover_auto_id_for_table(table, max_key);
        // 先分配新键再落盘：dat 记录分配后的高水位（≥ 已用键+1），下次重启不再撞。
        // 若落盘前有并发 insert，其键必小于本键（fetch_add 全序），dat 仍覆盖——
        // 至多下轮重启多一次对请求方不可见的自愈。
        let key = self.next_auto_id(table) as i64;
        tracing::info!(table = %table, max_key, new_key = key, "auto_id collision heal: counter advanced and new key allocated");
        if let Some(ref dir) = self.persist_dir
            && let Err(e) = crate::executor::save_auto_id_to_file(self, dir) {
                tracing::warn!(table = %table, error = %e, "auto_id heal persist failed (in-memory counter fixed, write unaffected)");
            }
        Some(key)
    }
}
