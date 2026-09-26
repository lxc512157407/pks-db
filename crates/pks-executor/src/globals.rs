//! 进程级全局状态（自 lib/mod.rs 下沉）。
//!
//! 归属：AUTO_ID 持久化、分布式 HLC 句柄、事务 TTL 常量。
//! 设计决策详见函数上方注释块（原文保留）。
#[cfg(feature = "distributed")]
use std::sync::Arc;
use std::sync::atomic::Ordering;

use crate::state::DsqpExecutor;

// S-3 instance-ize: SANDBOX/CRYPTO_GUARD/LAST_INTEGRITY_HASH 已迁移为
// DsqpExecutor 实例字段（sandbox/crypto_guard/last_integrity_hash）。
// 测试通过 executor.sandbox / executor.last_integrity_hash() 直接访问。

// 全局静态变量设计决策（H1/ENT1/CA1 重构已完成，Plan 4 Phase 2）
//
// 【保留为进程全局】
//   AUTO_ID, TXN_ID_COUNTER — 原子计数器，多实例共享无竞争，适合保持 static。
//
// 【已移入 DsqpExecutor 实例字段（Plan 4 Phase 2 完成）】
//   TXN_START_TIMES, VECTOR_STORES, TEXT_INDEXES, DEDUP_INDEXES, GRAPH_INDEXES,
//   ALT_INDEXES, CAMAL_TUNERS, IDEMPOTENCY_CACHE, INDEX_REBUILD_LOCK, KG_GRAPHS,
//   GRAPH_RAG_ENGINES, COLUMNAR_TABLES, EMBED_MANAGER, EMBED_CONFIG — 以上
//   全部迁移至 DsqpExecutor 实例字段，支持多租户/并发测试隔离。
// 🟡-2: AUTO_ID 也已移入 DsqpExecutor.auto_id_table (per-table DashMap)，
//       recover_auto_id/current_auto_id 全局函数废弃，改用 executor 方法。
// TXN_ID_COUNTER 已迁移为 DsqpExecutor 实例字段（state.rs），
// 非分布式模式下 next_txn_id() 使用实例级计数器；分布式模式由 HLC 接管。

/// 从持久化文件恢复 per-table AUTO_ID，避免启动时全表扫描。
///
/// 格式：JSON HashMap `{"table1": max_id1, "table2": max_id2}`
/// 兼容旧格式（单值 u64 字符串）：迁移为 `{"_default": value}`。
/// 返回 true 表示成功加载，false 表示文件不存在或格式无法解析。
pub fn load_auto_id_from_file(executor: &DsqpExecutor, persist_dir: &std::path::Path) -> bool {
    let path = persist_dir.join("auto_id.dat");
    if !path.exists() {
        return false;
    }
    let content = match std::fs::read_to_string(&path) {
        Ok(c) => c,
        Err(_) => return false,
    };

    // 尝试新格式：JSON HashMap
    if let Ok(map) = serde_json::from_str::<std::collections::HashMap<String, u64>>(&content) {
        for (table, max_id) in map {
            if max_id > 0 {
                executor.recover_auto_id_for_table(&table, max_id);
            }
        }
        return true;
    }

    // 兼容旧格式：单值 u64 字符串
    if let Ok(val) = content.trim().parse::<u64>() {
        if val > 0 {
            // 迁移：所有未显式恢复的表回退到此值
            executor.recover_auto_id_for_table("_default", val);
        }
        return true;
    }

    false
}

/// 将 per-table AUTO_ID 计数器持久化到文件。
///
/// 格式：JSON HashMap `{"table1": current_max1, ...}`
/// 在 create_table / drop_table 等变更操作后调用，确保重启后不丢失。
pub fn save_auto_id_to_file(
    executor: &DsqpExecutor,
    persist_dir: &std::path::Path,
) -> std::io::Result<()> {
    let path = persist_dir.join("auto_id.dat");
    let mut map: std::collections::HashMap<String, u64> = std::collections::HashMap::new();
    for entry in executor.auto_id_table.iter() {
        let current = entry.value().load(Ordering::SeqCst);
        if current > 0 {
            map.insert(entry.key().clone(), current);
        }
    }
    let json = serde_json::to_string_pretty(&map).map_err(|e| {
        std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            format!("failed to serialize auto_id: {}", e),
        )
    })?;
    crate::storage::io_util::pks_atomic_write(&path, json.as_bytes())
}

/// 全局 HLC 时钟句柄（分布式模式下初始化，未初始化时回退到本地计数器）
#[cfg(feature = "distributed")]
pub static DISTRIBUTED_HLC: once_cell::sync::OnceCell<Arc<crate::distributed::HlcClock>> =
    once_cell::sync::OnceCell::new();

/// 初始化分布式 HLC 时钟（分布式集群启动时调用一次）
#[cfg(feature = "distributed")]
pub fn init_distributed_hlc(hlc: Arc<crate::distributed::HlcClock>) {
    let _ = DISTRIBUTED_HLC.set(hlc);
}

/// L8: 事务 TTL（秒）。僵尸事务阈值，超过则拒绝 commit/rollback。
pub(crate) const TXN_TTL_SECS: u64 = 30;
