//! plan43 M3 / plan45 §1#8：record_cache 与 deleted_keys 的无上界护栏。
//!
//! 事实（2026-09-04 盘点）：两结构全仓无任何 clear 点，只增不赦——
//! 删除风暴（墓碑线性累积）与持续点查回填（cache 线性累积）在长跑下
//! 无界（v6 soak 谱系的同类风险面）。
//!
//! 2026-09-12 重设计（TPC-H SF=0.5 回归门根因，commit 2eef7c5b 引入）：
//! - 旧版：超限则全量清空缓存。扫描型负载（每个 key 访问一次）触发后
//!   每 65536 行清一次，每次 O(limit) + 写锁护航 → Q1/Q2/Q3 2-3x 回退。
//! - 新版：超限时拒绝准入（不插入缓存）。扫描负载后续 key 全部 skip，
//!   零清理成本 → 等价于绕过护栏（实测 Q1 759→296ms 恢复基线）。
//! - 缓存语义：纯优化，回填从 engine lazy-load（不缓存也能工作）。拒绝准入
//!   不影响正确性，只损失该 key 的缓存加速。
//! - 内存有界：只允许 total < limit 时准入 → 上限 ≤ limit + batch_size ≤ 65536 + 1024。
//! - 权衡：长跑点查负载可能"化石化"（前 65536 key 永远驻留），后续 key 永远 miss。
//!   未来方向：LRU 驱逐或时间窗口刷新。当前版本先解决扫描污染回归。
//!
//! 墓碑护栏保持全局清（复兴铁律要求 cache 全空，否则 stale 复活）。
//! 上限默认 65,536 行（行级 Arc<Row>，≈十至几十 MB 封顶）；
//! `PKS_RECORD_CACHE_MAX` 可覆盖（测试/嵌入式调价用）。

use super::open::BitcaskBackend;


const DEFAULT_CACHE_LIMIT: usize = 65_536;

fn cache_limit() -> usize {
    std::env::var("PKS_RECORD_CACHE_MAX")
        .ok()
        .and_then(|v| v.parse().ok())
        .filter(|v| *v > 0)
        .unwrap_or(DEFAULT_CACHE_LIMIT)
}

impl BitcaskBackend {
    /// record_cache 全局行数（表数通常个位数，O(表数) 求和便宜）。
    fn record_cache_total(&self) -> usize {
        self.record_cache.read().values().map(|t| t.len()).sum()
    }

    /// 墓碑全局条数。
    fn deleted_keys_total(&self) -> usize {
        self.deleted_keys.read().values().map(|t| t.len()).sum()
    }

    /// 缓存准入护栏（plan43 M3，2026-09-12 重设计）：
    /// 返回 true = 允许回填；false = 超限拒绝（调用方跳过缓存写入）。
    /// 拒绝准入时零清理成本 → 扫描型负载每个新 key 都被拒绝，无后续代价。
    /// 全局有界：准入只在 total < limit 时 → 总量 ≤ limit + batch。
    pub(crate) fn record_cache_admit(&self) -> bool {
        self.record_cache_admit_under(cache_limit())
    }

    /// 准入判定本体（limit 参数化：env 版与测试口共用）。
    fn record_cache_admit_under(&self, limit: usize) -> bool {
        self.record_cache_total() < limit
    }

    /// 墓碑写入前护栏：**先全局清 record_cache 再清墓碑**（顺序铁律：
    /// 只清当前表会让其他表的 stale 缓存行在墓碑清空后复活）。
    /// 删除风暴下墓碑封顶，cache 顺带回落。
    pub(crate) fn deleted_keys_evict_if_over(&self) {
        self.deleted_keys_evict_over(cache_limit());
    }

    /// 墓碑护栏本体（limit 参数化）。
    fn deleted_keys_evict_over(&self, limit: usize) {
        if self.deleted_keys_total() >= limit {
            self.record_cache.write().clear();
            self.deleted_keys.write().clear();
        }
    }
}

#[cfg(test)]
mod m3_tests {
    use super::super::open::BitcaskBackend;

    fn backend() -> BitcaskBackend {
        BitcaskBackend::open_memory().expect("open_memory")
    }

    /// 准入护栏：未超限时 admit == true，超限后 admit == false
    #[test]
    fn cache_admit_under_limit() {
        let b = backend();
        // 填 10 条，limit 20 → admit
        for i in 0i64..10 {
            b.record_cache.write()
                .entry("t".into())
                .or_default()
                .insert(i, std::sync::Arc::new(pks_common::value::Row {
                    key: i,
                    values: Default::default(),
                    field_names: Default::default(),
                 system_values: std::collections::HashMap::new()}));
        }
        assert!(b.record_cache_admit_under(20), "未超限应准入");
    }

    #[test]
    fn cache_admit_over_limit() {
        let b = backend();
        // 填 20 条，limit 10 → 超限拒绝
        for i in 0i64..20 {
            b.record_cache.write()
                .entry("t".into())
                .or_default()
                .insert(i, std::sync::Arc::new(pks_common::value::Row {
                    key: i,
                    values: Default::default(),
                    field_names: Default::default(),
                 system_values: std::collections::HashMap::new()}));
        }
        assert!(!b.record_cache_admit_under(10), "超限应拒绝");
    }

    /// 墓碑护栏：超限触发时 cache 与墓碑**同清**。
    #[test]
    fn tombstone_guard_clears_cache_first() {
        let b = backend();
        // 填 5 条缓存
        for i in 0i64..5 {
            b.record_cache.write()
                .entry("t".into())
                .or_default()
                .insert(i, std::sync::Arc::new(pks_common::value::Row {
                    key: i,
                    values: Default::default(),
                    field_names: Default::default(),
                 system_values: std::collections::HashMap::new()}));
        }
        // 填 8 条墓碑，limit 8
        for i in 0i64..8 {
            b.deleted_keys.write()
                .entry("t".into())
                .or_default()
                .insert(i);
        }

        // 墓碑超限 → 应触发清空
        b.deleted_keys_evict_over(8);
        assert_eq!(b.deleted_keys_total(), 0, "墓碑应清空");
        assert_eq!(b.record_cache_total(), 0, "cache 应联动清空");
    }

    /// 删除风暴形态：墓碑持续累积，护栏触发后回落封顶。
    #[test]
    fn tombstone_storm_stays_bounded() {
        let b = backend();
        let limit: usize = 10;
        for batch in 0..10 {
            // 每轮补到 limit
            for i in 0i64..limit as i64 {
                b.deleted_keys.write()
                    .entry("t".into())
                    .or_default()
                    .insert(i + batch as i64 * 100);
            }
            // 触发护栏
            b.deleted_keys_evict_over(limit);
            // 验证回落
            assert!(
                b.deleted_keys_total() < limit + limit,
                "第 {} 轮墓碑应被封顶，实际 {}",
                batch,
                b.deleted_keys_total()
            );
        }
    }
}
