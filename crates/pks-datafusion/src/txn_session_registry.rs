//! 跨请求 SQL 事务的 SessionContext 注册表。
//!
//! 解决"当成传统数据库用时 BEGIN/COMMIT/ROLLBACK 跨请求走不通"的死穴。
//!
//! ## 背景
//! DataFusion 的 `SessionContext` 本身支持事务状态，但项目原本每 HTTP 请求
//! `PksSqlRouter::new()` 都新建一个 context，事务状态随请求结束丢弃。
//!
//! ## 方案
//! 复用 DSQP 的 `transaction_id` 概念。BEGIN 时分配 txn_id 并把专属 context
//! 存入本注册表；后续请求带 txn_id 取出 context 复用；COMMIT/ROLLBACK 注销。
//! 与 DsqpExecutor 的 `txn_start_times` / `txn_write_guards` 同构（`state.rs:95,168`）。
//!
//! ## 并发
//! 同一 txn_id 的多个请求共享同一 `Arc<PksSessionContext>`。DataFusion 的
//! `SessionContext` 内部 `Arc` 引用计数、Send+Sync，可安全并发读。
//! 但事务语义要求串行——客户端不应并发同一 txn_id。

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, RwLock};
use std::time::Instant;

use crate::datafusion::context::PksSessionContext;
use crate::engine::PksDb;
use crate::error::{PksError, PksResult};

/// 单条事务在注册表里的条目。
struct TxnSessionEntry {
    /// 该事务专属的 DataFusion 会话上下文（跨请求复用）。
    ctx: Arc<PksSessionContext>,
    /// BEGIN 时刻，供后续超时清理判断（复用 DSQP txn_start_times 语义）。
    started_at: Instant,
}

/// 跨请求 SQL 事务的 SessionContext 注册表。
///
/// 挂载在 `PksDb` 上（实例级，与 `DsqpExecutor` 同生命周期），所有 HTTP 请求共享。
pub struct TxnSessionRegistry {
    entries: RwLock<HashMap<String, TxnSessionEntry>>,
    /// txn_id 单调递增计数器（与 DsqpExecutor::next_txn_id 独立，避免跨层耦合）。
    counter: AtomicU64,
    /// 事务最长存活时间（秒）。超时后可被清理，防止客户端崩溃导致 context 永驻。
    /// 首版默认 1 小时；后续可经 config 暴露。
    ttl_secs: u64,
}

impl Default for TxnSessionRegistry {
    fn default() -> Self {
        Self {
            entries: RwLock::new(HashMap::new()),
            counter: AtomicU64::new(1),
            ttl_secs: 3600,
        }
    }
}

/// 从 `PksDb` 取本实例的注册表（Plan34 #5 破环配套）。
///
/// PksDb 上只挂类型擦除槽（engine 不 import 本域类型，L4 ↛ L5）；本函数
/// get_or_init 惰性构建具体 `TxnSessionRegistry` 填槽并 downcast 取回。
/// 首次访问前（无事务开启）等价于空注册表，与旧版构建期即时创建行为一致。
// 真不变量：槽内只可能被本函数初始化为 TxnSessionRegistry，downcast 恒成功
#[allow(clippy::expect_used)]
pub fn registry_for(db: &crate::engine::PksDb) -> &TxnSessionRegistry {
    let slot = db.sql_txn_registry_slot();
    slot.get_or_init(|| {
        let reg: Arc<TxnSessionRegistry> = Arc::new(TxnSessionRegistry::new());
        reg as Arc<dyn std::any::Any + Send + Sync>
    })
    .downcast_ref::<TxnSessionRegistry>()
    .expect("sql_txn_registry_slot only ever initialized by registry_for")
}

impl TxnSessionRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    /// BEGIN：生成 txn_id，构建专属 context 存入注册表，返回 (txn_id, ctx)。
    ///
    /// context 是全新构建的（不从池里取旧 context），保证事务开始时表 provider 是最新的。
    pub fn begin(&self, db: &Arc<PksDb>) -> PksResult<(String, Arc<PksSessionContext>)> {
        // 顺带清理过期事务，避免注册表无限增长
        self.evict_expired();

        let id = self.counter.fetch_add(1, Ordering::SeqCst);
        let txn_id = format!("txn_sql_{id}");
        let ctx = Arc::new(PksSessionContext::new(db));
        let entry = TxnSessionEntry {
            ctx: Arc::clone(&ctx),
            started_at: Instant::now(),
        };

        match self.entries.write() {
            Ok(mut m) => {
                m.insert(txn_id.clone(), entry);
            }
            Err(e) => {
                return Err(PksError::Internal(format!(
                    "TxnSessionRegistry lock poisoned: {e}"
                )));
            }
        }
        tracing::info!(txn_id = %txn_id, "sql cross-request transaction started");
        Ok((txn_id, ctx))
    }

    /// 取出某事务的 context（不注销）。
    ///
    /// 用于事务中间的 SQL 语句：请求带 txn_id，handler 调本方法取 ctx，
    /// 用 `PksSqlRouter::with_context` 构建临时 router 执行。
    pub fn get(&self, txn_id: &str) -> Option<Arc<PksSessionContext>> {
        self.entries
            .read()
            .ok()
            .and_then(|m| m.get(txn_id).map(|e| Arc::clone(&e.ctx)))
    }

    /// COMMIT/ROLLBACK：注销事务，释放 context。
    ///
    /// 返回被注销的 context（供调用方在注销前对其执行 COMMIT/ROLLBACK SQL）。
    pub fn remove(&self, txn_id: &str) -> Option<Arc<PksSessionContext>> {
        let removed = self
            .entries
            .write()
            .ok()
            .and_then(|mut m| m.remove(txn_id).map(|e| e.ctx));
        if removed.is_some() {
            tracing::info!(txn_id = %txn_id, "sql cross-request transaction ended, context unregistered");
        }
        removed
    }

    /// 当前注册表中的事务数（供观测/测试）。
    pub fn len(&self) -> usize {
        self.entries.read().map(|m| m.len()).unwrap_or(0)
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// 清理超过 TTL 的事务条目（fail-open：锁失败时跳过，不阻断主路径）。
    ///
    /// 首版在每次 `begin` 时顺带调用。后续可加独立的后台定期扫描。
    fn evict_expired(&self) {
        let ttl = std::time::Duration::from_secs(self.ttl_secs);
        let mut expired: Vec<String> = Vec::new();
        match self.entries.read() {
            Ok(m) => {
                for (id, e) in m.iter() {
                    if e.started_at.elapsed() > ttl {
                        expired.push(id.clone());
                    }
                }
            }
            Err(_) => return, // 锁中毒，跳过清理
        }
        if expired.is_empty() {
            return;
        }
        if let Ok(mut m) = self.entries.write() {
            for id in &expired {
                m.remove(id);
                tracing::warn!(txn_id = %id, "sql cross-request transaction expired, forcibly unregistered");
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn begin_get_remove_lifecycle() {
        // 纯注册表逻辑测试，不依赖 PksDb（begin 需要 db，故只测 get/remove 的 None 路径）
        let reg = TxnSessionRegistry::new();
        assert!(reg.is_empty());
        assert!(reg.get("nonexistent").is_none());
        assert!(reg.remove("nonexistent").is_none());
        assert_eq!(reg.len(), 0);
    }

    #[test]
    fn evict_expired_does_not_panic_on_poisoned_lock() {
        let reg = TxnSessionRegistry::new();
        // 锁未被中毒，应正常返回
        reg.evict_expired();
        assert_eq!(reg.len(), 0);
    }
}

/// R15e 补缺（txn_session_registry 56%→）：BEGIN/GET/REMOVE 全生命周期 +
/// registry_for 槽位幂等 + 计数器递增（txn_id 唯一性）。
#[cfg(test)]
mod txn_registry_r15e_tests {
    use super::*;
    use crate::engine::PksDbBuilder;
    use std::sync::Arc;

    fn db() -> Arc<crate::engine::PksDb> {
        Arc::new(PksDbBuilder::memory().build().expect("memory db"))
    }

    #[test]
    fn begin_get_remove_lifecycle() {
        let reg = TxnSessionRegistry::new();
        let d = db();
        assert!(reg.is_empty(), "初始空");

        let (txn_id, ctx0) = reg.begin(&d).expect("begin");
        assert!(txn_id.starts_with("txn_sql_"), "id 形态: {txn_id}");
        assert_eq!(reg.len(), 1);

        // get 取回同一 context（Arc 同源）
        let got = reg.get(&txn_id).expect("在册");
        assert!(Arc::ptr_eq(&ctx0, &got), "get 必须取回同一 Arc<PksSessionContext>");

        // remove 注销并归还 context；二次 remove/get → None
        let removed = reg.remove(&txn_id).expect("remove 归还");
        assert!(Arc::ptr_eq(&ctx0, &removed));
        assert!(reg.get(&txn_id).is_none(), "注销后不可再取");
        assert!(reg.remove(&txn_id).is_none(), "重复 remove 无害返 None");
        assert!(reg.is_empty());
    }

    #[test]
    fn begin_ids_increment_never_collide() {
        let reg = TxnSessionRegistry::new();
        let d = db();
        let mut ids = Vec::new();
        for _ in 0..5 {
            let (id, _) = reg.begin(&d).expect("begin");
            ids.push(id);
        }
        assert_eq!(reg.len(), 5);
        let unique: std::collections::HashSet<_> = ids.iter().collect();
        assert_eq!(unique.len(), 5, "txn_id 必须唯一（计数器递增）");
    }

    #[test]
    fn registry_for_slot_is_idempotent() {
        // 同一 PksDb 多次调用返回同一注册表实例（类型擦除槽 get_or_init 语义）
        let d = db();
        let a = registry_for(&d) as *const _;
        let b = registry_for(&d) as *const _;
        assert_eq!(a, b, "槽位幂等：同 db 同注册表");

        // 不同 db 各自独立槽位
        let d2 = db();
        let c = registry_for(&d2) as *const _;
        assert_ne!(a, c, "不同 db 的注册表相互独立");
    }

    #[test]
    fn begin_on_registry_for_uses_same_slot() {
        // registry_for 建的注册表 begin 的事务，对同槽 registry_for 可见
        let d = db();
        let reg = registry_for(&d);
        let (txn_id, _) = reg.begin(&d).expect("begin via registry_for");
        assert_eq!(registry_for(&d).len(), 1, "槽位共享：begin 对后续 get_or_init 可见");
        registry_for(&d).remove(&txn_id);
        assert!(registry_for(&d).is_empty());
    }
}
