//! 全局唯一标识 `_pks_uid` 生成与异步回填。
//!
//! # 设计
//!
//! 每张表自动注入一个 `_pks_uid: String` 列（nullable）。insert 时该列留空，
//! 批量写入成功后异步回填，避免字符串生成阻塞热路径。
//!
//! ## `_pks_uid` 职责
//!
//! - **全局唯一标识**：跨节点/跨实例/数据湖合并时不撞键，用于全局搜索与溯源。
//! - **对用户透明**：建表自动注入，insert 自动填充，用户无需提供。
//! - **固定格式**：`pks-{epoch_ms}-{node}-{counter}`，候补场景下格式不重要，全局唯一即可。
//!
//! ## 与 `id`(i64 自增) 的关系
//!
//! - `id`：本地物理键，单调递增，承担 `get/scan_range` 快速定位 + zone map。
//! - `_pks_uid`：全局标识，跨节点唯一（`node` 段 + 本地 counter + 时间戳三重保证）。
//!
//! 两个键完全独立分层：`id` 管物理，`_pks_uid` 管数据湖语义。
//!
//! ## 全局搜索（复用现有 GSI，无需独立索引表）
//!
//! `_pks_uid` 作为普通 String 列存在，会被 GSI 自动索引（见 `select_gsi.rs` 的
//! `build_gsi_records`——它遍历所有字段建等值索引）。因此全局搜索直接走：
//! `gsi.equality.lookup(&gsi_field_key(table, "_pks_uid"), uid)` → RecordPtr →
//! 主表点查，O(1)。无需维护独立的 `__pks_global_uid` 资源表（曾考虑过，但
//! GSI 已提供等价能力，独立表是冗余中间层）。
//!
//! ## crash 安全
//!
//! 回填走 `update_with_txn`（落 WAL，AckLevel::Majority 复制）。crash 后 WAL 重放：
//! insert 行恢复（`_pks_uid` 仍为 NULL）→ worker 重启后继续补，幂等。
//!
//! ## 性能
//!
//! insert 热路径不做字符串生成（省 ~μs/行）；`spawn_blocking` 精准回填刚写入的 keys，
//! 零全表扫描。NULL 窗口仅为 worker 调度延迟（μs 级）。

use std::sync::atomic::{AtomicU64, Ordering};

/// 系统注入的全局唯一标识字段名。
pub const UID_FIELD: &str = "_pks_uid";

/// 本地 counter（单调递增，与 AUTO_ID 独立，专用于 uid 生成）。
/// 跨节点唯一性由 node 段 + 此 counter 共同保证。
static UID_COUNTER: AtomicU64 = AtomicU64::new(1);

/// 节点标识（0-99，默认 00；通过 `set_node_id` 配置）。
/// 分布式部署时各节点设不同值，保证跨节点 uid 不撞。
static NODE_ID: AtomicU64 = AtomicU64::new(0);

/// 恢复 UID 计数器：reopen 持久化库后，推过已存在最大值，防回退。
pub fn recover_uid_counter(max_existing: u64) {
    UID_COUNTER.fetch_max(max_existing.saturating_add(1), Ordering::SeqCst);
}

/// 配置节点 ID（0-99）。启动时调用一次。
pub fn set_node_id(id: u64) {
    // 限制 0-99，保证 uid 中 node 段始终 2 位
    NODE_ID.store(id.min(99), Ordering::SeqCst);
}

/// 获取当前节点 ID。
pub fn current_node_id() -> u64 {
    NODE_ID.load(Ordering::SeqCst)
}

/// 生成一个全局唯一标识。
///
/// 格式：`pks-{epoch_ms}-{node:02}-{counter:013}`
///
/// - `epoch_ms`：Unix 毫秒时间戳（候补时刻取值，反映生成时间）
/// - `node`：2 位节点 ID（区分分布式节点）
/// - `counter`：13 位十进制本地计数（单节点内单调，base10 保证字典序=数值序）
///
/// 示例：`pks-1782345678901-01-0000000000123`
///
/// 全局唯一性来源：node 段（跨节点）+ counter（单节点内单调）+ epoch_ms（时间维度）。
/// 即使两个节点同时取到相同 counter，node 段不同；即使同节点同 counter（理论不可能，
/// 原子操作保证），epoch_ms 段也极大概率不同。
pub fn generate_uid() -> String {
    let epoch_ms = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0);
    let node = NODE_ID.load(Ordering::SeqCst);
    let counter = UID_COUNTER.fetch_add(1, Ordering::SeqCst);
    format!("pks-{epoch_ms}-{node:02}-{counter:013}")
}

/// 解析 uid 中的节点段。
#[cfg(test)] // 仅单测消费（生成侧不回读）
fn parse_node_from_uid(uid: &str) -> u64 {
    uid.split('-')
        .nth(2)
        .and_then(|s| s.parse().ok())
        .unwrap_or(0)
}

/// 检查 entity 是否已定义 `_pks_uid` 字段。
pub fn entity_has_uid_field(fields: &[crate::entity::field::FieldDef]) -> bool {
    fields.iter().any(|f| f.name == UID_FIELD)
}

/// 异步回填指定表、指定 keys 的 `_pks_uid`。
///
/// `_pks_uid` 是数据湖级别的全局唯一资源标识（格式 `pks-{epoch_ms}-{node}-{counter}`），
/// 通过它可以追溯资源属于哪个节点、什么时间创建的。它与业务事务原子性无关——
/// 是元数据标记，不是业务数据的一部分。异步回填是正确的设计选择：
/// 不应阻塞 insert 热路径，也不需要在用户事务的锁范围内执行。
///
/// 对每个 key：读行 → 若 `_pks_uid` 为 NULL/缺失 → 生成 → `update_with_txn`。
/// 幂等：已填的行跳过，重入安全（crash 后 WAL 重放可继续）。
///
/// 在 `spawn_blocking` 中调用，不阻塞 insert 热路径。接收 `Arc<dyn StorageBackend>`
/// 而非 `Arc<PksDb>`，避免执行器层对引擎层的循环依赖。
///
/// # 全局搜索复用 GSI
///
/// `_pks_uid` 填值后，GSI（`select_gsi.rs` 的 `gsi_update`，在 insert/update 时自动调用）
/// 会给它建等值索引。因此无需本函数维护独立的索引表——全局搜索走现成 GSI。
pub fn backfill_uids(
    storage: std::sync::Arc<dyn crate::storage::pks_backend::StorageBackend>,
    table: String,
    keys: Vec<i64>,
    generation: u64,
) {
    for key in keys {
        // 读当前行
        let row = match storage.get(&table, key) {
            Ok(Some(r)) => r,
            Ok(None) => continue, // 行已删，跳过
            Err(e) => {
                tracing::warn!(table = %table, key, error = %e, "uid backfill: failed to read row, skipped");
                continue;
            }
        };
        // 检查 _pks_uid 是否已填（幂等）
        let already_filled = row
            .field_names
            .iter()
            .position(|name| name == UID_FIELD)
            .and_then(|idx| row.values.get(idx))
            .map(|v| !matches!(v, crate::storage::pks_backend::CompactValue::Null))
            .unwrap_or(false);
        if already_filled {
            continue; // 已回填（幂等）
        }
        // B49 架构级代际校验：spawn 时的表代际已变（DROP/重建）= 本任务
        // 的全部读行快照属于旧世界——整体放弃。与内容指纹二次校验双保险。
        if generation != 0 && storage.table_generation(&table) != generation {
            continue;
        }
        // B49 写前二次校验（幽灵行根治）：get（读行）与 update_with_txn（写回）
        // 之间隔着 tokio blocking 池的调度窗口——期间表可能被 DROP+重建、
        // 同 key 行可能被新 INSERT 重写（SLT index/delete 万行语料实锤：
        // 回填把旧行值写进重建后的新表 = 幽灵行）。update 前重读比对：
        // 行消失（表被 DROP，storage.get 返回 TableNotFound）或内容已变
        // （非当初读到的行）一律放弃——uid 是元数据标记，丢一次回填无害，
        // 写错行有害。内容指纹取 key 列 + 末列（ROW 扁平序，足够区分
        // 同 key 不同代际的行）。
        let fingerprint = (
            row.values.first().cloned(),
            row.values.last().cloned(),
        );
        let row_now = match storage.get(&table, key) {
            Ok(Some(r)) => r,
            Ok(None) => continue,
            Err(_) => continue, // 表已删（TableNotFound）等——放弃回填
        };
        let fingerprint_now = (
            row_now.values.first().cloned(),
            row_now.values.last().cloned(),
        );
        if fingerprint != fingerprint_now {
            continue; // 行已被 DROP+重建/重写——旧回填作废
        }
        let already_filled_now = row_now
            .field_names
            .iter()
            .position(|name| name == UID_FIELD)
            .and_then(|idx| row_now.values.get(idx))
            .map(|v| !matches!(v, crate::storage::pks_backend::CompactValue::Null))
            .unwrap_or(false);
        if already_filled_now {
            continue; // 二次读期间已被并发回填（幂等）
        }
        // 生成并回填
        let uid = generate_uid();
        let mut patch = std::collections::HashMap::new();
        patch.insert(UID_FIELD.to_string(), serde_json::json!(uid));
        if let Err(e) = storage.update_with_txn(&table, key, patch, None) {
            tracing::warn!(table = %table, key, error = %e, "uid backfill: update failed");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn uid_format() {
        let uid = generate_uid();
        assert!(uid.starts_with("pks-"), "uid 应以 pks- 开头: {uid}");
        let parts: Vec<&str> = uid.split('-').collect();
        assert_eq!(parts.len(), 4, "uid 应有 4 段: {uid}");
        assert!(parts[1].len() >= 10, "epoch_ms 段: {}", parts[1]);
        assert_eq!(parts[2].len(), 2, "node 段应为 2 位: {}", parts[2]);
        assert_eq!(parts[3].len(), 13, "counter 段应为 13 位: {}", parts[3]);
    }

    #[test]
    fn uid_unique() {
        // 连续生成 10000 个，应全部唯一
        let mut seen = std::collections::HashSet::new();
        for _ in 0..10000 {
            let uid = generate_uid();
            assert!(seen.insert(uid), "uid 重复");
        }
    }

    #[test]
    fn uid_node_distinguishes() {
        set_node_id(7);
        let uid_a = generate_uid();
        set_node_id(3);
        let uid_b = generate_uid();
        let node_a: u64 = uid_a.split('-').nth(2).unwrap().parse().unwrap();
        let node_b: u64 = uid_b.split('-').nth(2).unwrap().parse().unwrap();
        assert_eq!(node_a, 7);
        assert_eq!(node_b, 3);
    }

    #[test]
    fn uid_counter_monotonic() {
        let c1: u64 = generate_uid().split('-').nth(3).unwrap().parse().unwrap();
        let c2: u64 = generate_uid().split('-').nth(3).unwrap().parse().unwrap();
        assert!(c2 > c1, "counter 应单调递增");
    }

    #[test]
    fn recover_uid_counter_no_regression() {
        let before = UID_COUNTER.load(Ordering::SeqCst);
        recover_uid_counter(before + 1000);
        assert!(UID_COUNTER.load(Ordering::SeqCst) >= before + 1001);
        // 已超过的值不应回退
        recover_uid_counter(1);
        assert!(UID_COUNTER.load(Ordering::SeqCst) >= before + 1001);
    }

    #[test]
    fn entity_has_uid_field_detects() {
        use crate::entity::field::{FieldDef, FieldType};
        let with_uid = vec![
            FieldDef {
                name: "id".into(),
                ..Default::default()
            },
            FieldDef {
                name: UID_FIELD.into(),
                field_type: FieldType::String,
                ..Default::default()
            },
        ];
        let without = vec![FieldDef {
            name: "id".into(),
            ..Default::default()
        }];
        assert!(entity_has_uid_field(&with_uid));
        assert!(!entity_has_uid_field(&without));
    }

    #[test]
    fn parse_node_correct() {
        set_node_id(42);
        let uid = generate_uid();
        assert_eq!(parse_node_from_uid(&uid), 42);
    }
}
