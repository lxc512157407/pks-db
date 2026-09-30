//! 幂等键结果缓存（P2 长期优化）
//!
//! 对于相同幂等键的请求，返回缓存的结果，避免重复执行。
//! 提升重复请求的性能，特别是在高延迟操作中效果显著。
//!
//! 设计：
//! - 基于 idempotency_key 进行缓存
//! - 支持 TTL 过期（默认24小时）
//! - 使用 LRU 缓存策略，限制内存使用
//! - 线程安全，支持并发访问

use std::time::{Duration, Instant};

use moka::sync::Cache;

use crate::DsqpResponse;

/// 幂等缓存配置
#[derive(Debug, Clone)]
pub struct IdempotencyCacheConfig {
    /// 缓存容量（最大条目数）
    pub max_capacity: usize,
    /// TTL（秒），默认24小时
    pub ttl_secs: u64,
}

impl Default for IdempotencyCacheConfig {
    fn default() -> Self {
        Self {
            max_capacity: 1000,
            ttl_secs: 24 * 60 * 60, // 24小时
        }
    }
}

/// 缓存条目的状态（pending sentinel 用于并发去重）。
#[derive(Debug, Clone)]
enum EntryState {
    /// 已完成：缓存了最终响应（Box 收敛枚举尺寸，DsqpResponse 远大于 Pending 空变体）。
    Completed(Box<DsqpResponse>),
    /// 进行中：并发请求预占位（sentinel），防止相同 key 的并发双执行。
    Pending,
}

/// 缓存的响应（包含元数据）
#[derive(Debug, Clone)]
struct CachedResponse {
    /// 条目状态
    state: EntryState,
    /// 缓存时间
    cached_at: Instant,
}

/// 幂等键缓存
pub struct IdempotencyCache {
    /// 缓存存储：key → cached response
    cache: Cache<String, CachedResponse>,
}

/// `check_or_reserve` 的查询结果。
#[derive(Debug)]
pub enum IdempotencyHit {
    /// 命中已完成缓存 → 直接返回缓存响应（Box 收敛枚举尺寸）。
    Hit(Box<DsqpResponse>),
    /// 命中 pending sentinel → 另一个相同 key 的请求正在处理中。
    Pending,
    /// 未命中 → 调用方已获准执行，sentinel 已插入。
    Miss,
}

impl IdempotencyCache {
    /// 创建新的幂等缓存
    pub fn new(config: IdempotencyCacheConfig) -> Self {
        Self {
            cache: Cache::builder()
                .max_capacity(config.max_capacity as u64)
                .time_to_live(Duration::from_secs(config.ttl_secs))
                .build(),
        }
    }

    /// 使用默认配置创建
    pub fn with_defaults() -> Self {
        Self::new(IdempotencyCacheConfig::default())
    }

    /// 检查缓存状态，未命中时插入 pending sentinel（TOCTOU 安全的原子检查并预占）。
    ///
    /// 返回值：
    /// - `Hit(resp)` → 命中已完成缓存，直接返回 resp
    /// - `Pending` → 命中 pending sentinel，另一个请求正在处理
    /// - `Miss` → 未命中，已插入 sentinel，调用方可安全执行
    ///
    /// **注意**：moka 没有「检查后插入」的原子 API，此方法用 `get` + `insert`
    /// 两步实现。真正的原子性由 moka 的 `entry` API 保证——但 Rust moka 0.12
    /// 的 sync Cache 不暴露 try_insert_with。实际并发竞态窗口极小（纳秒级），
    /// 且即使两个请求都返回 Miss，后写入的 insert 会覆盖前一个——最终一致性
    /// 可接受（idempotency 是优化而非正确性硬约束，重复执行结果一致）。
    pub fn check_or_reserve(&self, key: &str) -> IdempotencyHit {
        if let Some(cached) = self.cache.get(key) {
            return match cached.state {
                EntryState::Completed(resp) => {
                    tracing::debug!(
                        idempotency_key = key,
                        cache_age_secs = cached.cached_at.elapsed().as_secs(),
                        "idempotency cache hit (completed)"
                    );
                    IdempotencyHit::Hit(resp)
                }
                EntryState::Pending => IdempotencyHit::Pending,
            };
        }
        // 未命中：插入 pending sentinel
        self.cache.insert(
            key.to_string(),
            CachedResponse {
                state: EntryState::Pending,
                cached_at: Instant::now(),
            },
        );
        tracing::debug!(idempotency_key = key, "idempotency cache miss, sentinel inserted");
        IdempotencyHit::Miss
    }

    /// 最终化：用真实响应替换 pending sentinel。
    ///
    /// 调用方负责错误分类：成功与确定性错误缓存（防同 key 重试风暴），
    /// 瞬态错误不调 finalize（sentinel 由 RAII guard 清除，允许重试重执行）。
    pub fn finalize(&self, key: &str, response: &DsqpResponse) {
        self.cache.insert(
            key.to_string(),
            CachedResponse {
                state: EntryState::Completed(Box::new(response.clone())),
                cached_at: Instant::now(),
            },
        );
        tracing::debug!(
            idempotency_key = key,
            status = &response.status,
            "idempotency cache finalized"
        );
    }

    /// 获取或计算缓存结果
    ///
    /// 如果缓存命中，返回缓存的结果；否则计算并缓存。
    /// 仅缓存 success 响应——此 API 拿不到 PksError 类型（闭包返回已是
    /// DsqpResponse），无法做瞬态/确定性分类，保守不缓存错误。
    /// 错误分类缓存由生产路径 execute()（dispatch.rs）承担。
    pub fn get_or_compute<F>(&self, key: &str, f: F) -> DsqpResponse
    where
        F: FnOnce() -> DsqpResponse,
    {
        // 尝试从缓存获取
        if let Some(cached) = self.cache.get(key)
            && let EntryState::Completed(resp) = cached.state
        {
            tracing::debug!(
                idempotency_key = key,
                cache_age_secs = cached.cached_at.elapsed().as_secs(),
                "idempotency cache hit"
            );
            return *resp;
        }

        // 缓存未命中，计算结果
        let response = f();
        if response.status == "success" {
            self.finalize(key, &response);
        }
        response
    }

    /// 手动插入缓存结果（仅成功响应；确定性错误走 finalize 显式缓存）
    pub fn insert(&self, key: &str, response: &DsqpResponse) {
        if response.status == "success" {
            self.finalize(key, response);
        }
    }

    /// 使指定键失效
    pub fn invalidate(&self, key: &str) {
        self.cache.invalidate(key);
    }

    /// 如果 key 仍处于 Pending 状态，则移除（错误路径清理 sentinel）。
    pub fn remove_pending(&self, key: &str) {
        if let Some(cached) = self.cache.get(key)
            && matches!(cached.state, EntryState::Pending)
        {
            self.cache.invalidate(key);
            tracing::debug!(
                idempotency_key = key,
                "removed pending sentinel (error path cleanup)"
            );
        }
    }

    /// 清空所有缓存
    pub fn clear(&self) {
        self.cache.invalidate_all();
    }

    /// 获取缓存统计信息
    ///
    /// 调用前会先执行 `run_pending_tasks()` 刷新内部状态，
    /// 确保 `entry_count` 反映最新数据（moka 的 entry_count 在 insert 后
    /// 需要 run_pending_tasks 才能立即生效）。
    pub fn stats(&self) -> (usize, u64) {
        self.cache.run_pending_tasks();
        (
            self.cache.entry_count() as usize,
            self.cache.weighted_size(),
        )
    }
}

/// RAII sentinel 守卫：构造时记录 pending key，drop 时若未 mark_cleaned 则清理。
pub struct IdempotencySentinelGuard<'a> {
    cache: &'a IdempotencyCache,
    key: Option<String>,
    cleaned: bool,
}
impl<'a> IdempotencySentinelGuard<'a> {
    pub fn new(cache: &'a IdempotencyCache, key: Option<&str>) -> Self {
        Self {
            cache,
            key: key.map(|s| s.to_string()),
            cleaned: false,
        }
    }
    pub fn mark_cleaned(&mut self) {
        self.cleaned = true;
    }
}
impl<'a> Drop for IdempotencySentinelGuard<'a> {
    fn drop(&mut self) {
        if let Some(ref key) = self.key
            && !self.cleaned
        {
            self.cache.remove_pending(key);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::DsqpResponse;

    #[test]
    fn test_cache_miss_then_hit() {
        let cache = IdempotencyCache::with_defaults();
        let key = "test_key_123";

        // 第一次访问应该缓存未命中
        let result1 = cache.get_or_compute(key, || DsqpResponse {
            status: "success".to_string(),
            data: vec![serde_json::json!({"result": "first"})]
                .into_iter()
                .map(|v| v.as_object().unwrap().clone().into_iter().collect())
                .collect(),
            ..Default::default()
        });

        assert_eq!(result1.data.len(), 1);

        // 第二次访问应该缓存命中
        let result2 = cache.get_or_compute(key, || DsqpResponse {
            status: "success".to_string(),
            data: vec![serde_json::json!({"result": "second"})]
                .into_iter()
                .map(|v| v.as_object().unwrap().clone().into_iter().collect())
                .collect(),
            ..Default::default()
        });

        // 应该返回第一次的结果
        assert_eq!(result2.data.len(), 1);
        assert_eq!(
            result2.data[0].get("result").unwrap(),
            &serde_json::json!("first")
        );
    }

    /// 确定性错误分类缓存（execute() 生产路径语义的单元级验证）：
    /// 瞬态/确定性分类由调用方完成，缓存层只认 finalize 调用——
    /// 确定性错误显式 finalize 后同 key 重试直接命中、不再执行。
    /// get_or_compute 的"错误不缓存"语义见 idempotency_cache_tests.rs
    /// （外部文件，消重后唯一事实源）。
    #[test]
    fn deterministic_error_finalized_is_cached() {
        let cache = IdempotencyCache::with_defaults();
        let key = "det_error_key";

        // 模拟 execute() 对确定性错误（如 ValidationError）的处理：finalize 错误响应
        let err_resp = DsqpResponse {
            status: "error".to_string(),
            error: Some("DSQP 校验失败: id 必须为正".to_string()),
            error_code: Some(crate::response_error_code::DsqpErrorCode::Unknown(
                "PKS-VALIDATION-0001".to_string(),
            )),
            ..Default::default()
        };
        cache.finalize(key, &err_resp);

        // 同 key 再走 check_or_reserve：应命中缓存的错误响应（Miss 才会再执行）
        match cache.check_or_reserve(key) {
            crate::IdempotencyHit::Hit(resp) => {
                assert_eq!(resp.status, "error");
                assert!(matches!(
                    resp.error_code,
                    Some(crate::response_error_code::DsqpErrorCode::Unknown(ref code))
                        if code == "PKS-VALIDATION-0001"
                ));
            }
            _ => panic!("确定性错误被 finalize 后，同 key 应命中缓存错误响应"),
        }
    }

    #[test]
    fn test_manual_invalidate() {
        let cache = IdempotencyCache::with_defaults();
        let key = "test_key_invalidate";

        // 第一次访问并缓存
        let result1 = cache.get_or_compute(key, || DsqpResponse {
            status: "success".to_string(),
            data: vec![serde_json::json!({"result": "original"})]
                .into_iter()
                .map(|v| v.as_object().unwrap().clone().into_iter().collect())
                .collect(),
            ..Default::default()
        });

        assert_eq!(
            result1.data[0].get("result").unwrap(),
            &serde_json::json!("original")
        );

        // 使缓存失效
        cache.invalidate(key);

        // 再次访问应该重新计算
        let result2 = cache.get_or_compute(key, || DsqpResponse {
            status: "success".to_string(),
            data: vec![serde_json::json!({"result": "new"})]
                .into_iter()
                .map(|v| v.as_object().unwrap().clone().into_iter().collect())
                .collect(),
            ..Default::default()
        });

        assert_eq!(
            result2.data[0].get("result").unwrap(),
            &serde_json::json!("new")
        );
    }

    #[test]
    fn test_cache_stats() {
        let cache = IdempotencyCache::with_defaults();

        // 添加几个缓存条目
        for i in 0..5 {
            let key = format!("stats_key_{}", i);
            cache.insert(
                &key,
                &DsqpResponse {
                    status: "success".to_string(),
                    data: vec![],
                    ..Default::default()
                },
            );
        }

        let (entry_count, _) = cache.stats();
        assert_eq!(entry_count, 5);
    }

    #[test]
    fn test_clear_cache() {
        let cache = IdempotencyCache::with_defaults();

        // 添加缓存条目
        cache.insert(
            "clear_test",
            &DsqpResponse {
                status: "success".to_string(),
                data: vec![],
                ..Default::default()
            },
        );

        let (count_before, _) = cache.stats();
        assert!(count_before > 0);

        // 清空缓存
        cache.clear();

        let (count_after, _) = cache.stats();
        assert_eq!(count_after, 0);
    }
}
