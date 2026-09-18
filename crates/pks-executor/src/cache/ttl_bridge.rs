//! TTL bridge —— 测试兼容 shim。
//!
//! 原中间层 `ttl_bridge` 在 commit 7346aaca〔sha 验伪 2026-09-18〕 删除（生产代码改用 `executor.ttl_manager`
//! 实例，消除多实例串扰）。本模块保留 `register_ttl`/`has_ttl`/`is_expired` 三个 free fn，
//! 委托一个静态 `TtlManager`，仅供遗留单实例测试使用（同 `RESULT_BUFFER` / audit shim 模式）；
//! 生产代码已全部改走实例。

use crate::storage::ttl::TtlManager;
use once_cell::sync::Lazy;

static GLOBAL_TTL: Lazy<TtlManager> = Lazy::new(TtlManager::new);

/// 注册 TTL（测试兼容 shim，委托静态 TtlManager）
pub fn register_ttl(table: &str, key: i64, ttl_secs: u64) {
    GLOBAL_TTL.register(table, key, ttl_secs);
}

/// 查询是否注册了 TTL（测试兼容 shim）
pub fn has_ttl(table: &str, key: i64) -> bool {
    GLOBAL_TTL.has_ttl(table, key)
}

/// 查询是否已过期（测试兼容 shim）
pub fn is_expired(table: &str, key: i64) -> bool {
    GLOBAL_TTL.is_expired(table, key)
}

// plan41.1 P0 批次C：shim 三函数生命周期 + ttl_secs=0 语义
#[cfg(test)]
#[path = "ttl_bridge_cov_tests.rs"]
mod ttl_bridge_cov_tests;
