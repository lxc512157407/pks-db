//! TTL 自动过期清理
//!
//! 基于 Instant 时间戳的 TTL 机制，注册每条数据的过期时间。
//! 查询时检查 key 是否已过期。
//!
//! 设计：
//!   - 写入时注册 TTL：`register(table, key, ttl_secs)`
//!   - 查询时检查：`is_expired(table, key)` → true 表示已过期
//!   - `is_alive(table, key)` → true 表示有 TTL 且未过期
//!
//! DSQP 用法：
//! ```json
//! {"operation": "insert", "table": "sessions", "data": {"token": "abc"}, "ttl": 3600}
//! ```

use std::collections::HashMap as StdMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Once, RwLock};
use std::time::{Duration, Instant};

// STATIC_OK: 进程级单次初始化守护
static CLEANUP_WORKER: Once = Once::new();

/// H67 修复：cleanup worker 的停止信号
// STATIC_OK: 原子关闭标志
static SHUTDOWN_FLAG: AtomicBool = AtomicBool::new(false);

/// TTL 注册表 — key: "table:key", value: 过期时间点
// S-3 FIXED: instance-ized — 现在支持多实例隔离
pub struct TtlManager {
    expiry_map: RwLock<StdMap<String, Instant>>,
}

impl Default for TtlManager {
    fn default() -> Self {
        Self {
            expiry_map: RwLock::new(StdMap::new()),
        }
    }
}

impl TtlManager {
    /// 创建新的TTL管理器
    pub fn new() -> Self {
        Self::default()
    }

    /// 安全写锁辅助
    fn write_map(&self) -> Option<std::sync::RwLockWriteGuard<'_, StdMap<String, Instant>>> {
        self.expiry_map.write().ok()
    }

    /// 安全读锁辅助
    fn read_map(&self) -> Option<std::sync::RwLockReadGuard<'_, StdMap<String, Instant>>> {
        self.expiry_map.read().ok()
    }

    /// 注册TTL
    pub fn register(&self, table: &str, key: i64, ttl_secs: u64) {
        if ttl_secs == 0 {
            return;
        }
        let cache_key = format!("{}:{}", table, key);
        // GATE-01 修复：超大 ttl_secs 会令 Instant + Duration 溢出 panic。
        // 语义：溢出 = 永不过期。回退用 100 年（绝对安全，所有平台 Instant 都装得下）。
        let now = Instant::now();
        let expiry = now
            .checked_add(Duration::from_secs(ttl_secs))
            .unwrap_or_else(|| now + Duration::from_secs(100 * 365 * 24 * 3600));
        if let Some(mut map) = self.write_map() {
            map.insert(cache_key, expiry);
        }
    }

    /// 检查 key 是否有有效的 TTL（已注册且未过期）
    pub fn is_alive(&self, table: &str, key: i64) -> bool {
        let cache_key = format!("{}:{}", table, key);
        match self.read_map() {
            Some(map) => match map.get(&cache_key) {
                Some(expiry) => Instant::now() < *expiry,
                None => false,
            },
            _ => false,
        }
    }

    /// 检查 key 是否注册了 TTL（不管是否过期）
    pub fn has_ttl(&self, table: &str, key: i64) -> bool {
        let cache_key = format!("{}:{}", table, key);
        self.read_map().is_some_and(|map| map.contains_key(&cache_key))
    }

    /// 检查数据是否已过期（注册了 TTL 且已过期）
    pub fn is_expired(&self, table: &str, key: i64) -> bool {
        let cache_key = format!("{}:{}", table, key);
        match self.read_map() {
            Some(map) => {
                match map.get(&cache_key) {
                    Some(expiry) => Instant::now() >= *expiry,
                    None => false, // 没有注册 TTL → 不算过期
                }
            }
            _ => false,
        }
    }

    /// 移除 TTL 注册
    pub fn remove(&self, table: &str, key: i64) {
        let cache_key = format!("{}:{}", table, key);
        if let Some(mut map) = self.write_map() {
            map.remove(&cache_key);
        }
    }

    /// 使表的所有TTL过期
    pub fn invalidate_table(&self, table: &str) {
        let prefix = format!("{}:", table);
        if let Some(mut map) = self.write_map() {
            map.retain(|key, _| !key.starts_with(&prefix));
        }
    }

    /// 清理所有已过期的 TTL 条目（惰性清理，防止内存泄漏）
    pub fn cleanup_expired(&self) {
        let now = Instant::now();
        if let Some(mut map) = self.write_map() {
            map.retain(|_, expiry| now < *expiry);
        }
    }

    /// 获取当前注册的TTL数量（用于测试）
    #[doc(hidden)]
    pub fn len(&self) -> usize {
        self.read_map().map(|map| map.len()).unwrap_or(0)
    }
}

// 全局单例（向后兼容）
// S-3 NOTE: 保留全局实例以支持现有API，新代码应通过实例调用
static GLOBAL_TTL_MANAGER: once_cell::sync::Lazy<TtlManager> =
    once_cell::sync::Lazy::new(TtlManager::new);

/// 全局单例访问器（向后兼容）
pub fn global_ttl_manager() -> &'static TtlManager {
    &GLOBAL_TTL_MANAGER
}

// ============ 全局包装函数（向后兼容） ============

/// 注册 TTL
pub fn register(table: &str, key: i64, ttl_secs: u64) {
    ensure_cleanup_worker();
    GLOBAL_TTL_MANAGER.register(table, key, ttl_secs);
}

/// 检查 key 是否有有效的 TTL（已注册且未过期）
pub fn is_alive(table: &str, key: i64) -> bool {
    GLOBAL_TTL_MANAGER.is_alive(table, key)
}

/// 检查 key 是否注册了 TTL（不管是否过期）
pub fn has_ttl(table: &str, key: i64) -> bool {
    GLOBAL_TTL_MANAGER.has_ttl(table, key)
}

/// 检查数据是否已过期（注册了 TTL 且已过期）
pub fn is_expired(table: &str, key: i64) -> bool {
    GLOBAL_TTL_MANAGER.is_expired(table, key)
}

/// 移除 TTL 注册
pub fn remove(table: &str, key: i64) {
    GLOBAL_TTL_MANAGER.remove(table, key);
}

/// 清理指定表的所有 TTL
pub fn invalidate_table(table: &str) {
    GLOBAL_TTL_MANAGER.invalidate_table(table);
}

/// 清理所有已过期的 TTL 条目（惰性清理，防止内存泄漏）
pub fn cleanup_expired() {
    GLOBAL_TTL_MANAGER.cleanup_expired();
}

/// 启动 cleanup worker（惰性初始化）
fn ensure_cleanup_worker() {
    CLEANUP_WORKER.call_once(|| {
        std::thread::spawn(|| {
            loop {
                // H67 修复：用短间隔轮询检查 shutdown 信号，实现优雅关闭
                // 每 60 秒执行一次 cleanup，但每 1 秒检查一次 shutdown
                for _ in 0..60 {
                    if SHUTDOWN_FLAG.load(Ordering::SeqCst) {
                        tracing::info!("TTL cleanup worker 正在优雅退出");
                        return;
                    }
                    std::thread::sleep(Duration::from_secs(1));
                }
                cleanup_expired();
            }
        });
    });
}

/// H67 修复：通知 cleanup worker 优雅退出
///
/// 在进程关闭/数据库 close 时调用。
/// worker 会在最多 1 秒内检测到信号并退出。
pub fn shutdown() {
    SHUTDOWN_FLAG.store(true, Ordering::SeqCst);
}
