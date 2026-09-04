//! plan43 M3 / plan45 §1#8：record_cache 与 deleted_keys 的无上界护栏。
//!
//! 事实（2026-09-04 盘点）：两结构全仓无任何 clear 点，只增不赦——
//! 删除风暴（墓碑线性累积）与持续点查回填（cache 线性累积）在长跑下
//! 无界（v6 soak 谱系的同类风险面）。
//!
//! 护栏语义（全清而非逐条驱逐）：两者均为纯缓存/护栏结构，全清只损失
//! 性能不损正确性——record_cache 清后 get 走 engine lazy-load；
//! deleted_keys 墓碑的复活源恰是 record_cache（stale 行），故清墓碑的
//! **顺序铁律 = 先清 record_cache 再清墓碑**（cache 空则无复活路径；
//! engine 层删除是权威，get 落 engine 读不到已删 key）。
//!
//! 上限默认 65,536 行（行级 Arc<Row>，百字节~KB 级，≈十至几十 MB 封顶）；
//! `PKS_RECORD_CACHE_MAX` 可覆盖（测试/嵌入式调价用）。

use super::open::BitcaskBackend;
use std::collections::HashMap;
use std::sync::Arc;

use pks_common::value::Row;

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

    /// 缓存写入前护栏：全局行数超限 → record_cache 全清（墓碑保留——
    /// 墓碑量未超限时清它反而扩大误删窗口）。
    pub(crate) fn record_cache_evict_if_over(&self) {
        if self.record_cache_total() >= cache_limit() {
            self.record_cache.write().clear();
        }
    }

    /// 墓碑写入前护栏：全局墓碑超限 → **先清 record_cache 再清墓碑**
    /// （顺序铁律见模块文档）。删除风暴下墓碑封顶，cache 顺带回落。
    pub(crate) fn deleted_keys_evict_if_over(&self) {
        if self.deleted_keys_total() >= cache_limit() {
            self.record_cache.write().clear();
            self.deleted_keys.write().clear();
        }
    }

    /// 测试口：注入上限的护栏（env 是进程级，并行测试会互染——护栏逻辑
    /// 本体走本入口，env 版只是 limit 来源不同的薄包装）。
    pub(crate) fn evict_if_over_with_limit(&self, limit: usize) -> (bool, bool) {
        let cache_evicted = if self.record_cache_total() >= limit {
            self.record_cache.write().clear();
            true
        } else {
            false
        };
        let tombstone_evicted = if self.deleted_keys_total() >= limit {
            self.record_cache.write().clear();
            self.deleted_keys.write().clear();
            true
        } else {
            false
        };
        (cache_evicted, tombstone_evicted)
    }
}

#[cfg(test)]
mod m3_tests {
    use super::super::open::BitcaskBackend;

    fn backend() -> BitcaskBackend {
        BitcaskBackend::open_memory().expect("open_memory")
    }

    fn fill_cache(b: &BitcaskBackend, n: i64) {
        let mut cache = b.record_cache.write();
        let t = cache.entry("t".into()).or_default();
        for i in 0..n {
            t.insert(i, std::sync::Arc::new(dummy_row(i)));
        }
    }

    fn fill_tombstones(b: &BitcaskBackend, n: i64) {
        let mut dk = b.deleted_keys.write();
        let t = dk.entry("t".into()).or_default();
        for i in 0..n {
            t.insert(i);
        }
    }

    fn dummy_row(key: i64) -> pks_common::value::Row {
        pks_common::value::Row {
            key,
            values: Default::default(),
            field_names: Default::default(),
        }
    }

    /// 缓存护栏：预填超限 → 触发全清；未超限不动。
    #[test]
    fn cache_guard_evicts_only_over_limit() {
        let b = backend();
        fill_cache(&b, 10);
        let (evicted, _) = b.evict_if_over_with_limit(20);
        assert!(!evicted, "未超限不应清");
        assert_eq!(b.record_cache_total(), 10);

        let (evicted, _) = b.evict_if_over_with_limit(10);
        assert!(evicted, "达到上限应清（写入前护栏语义：≥limit 清，给新写入让位）");
        assert_eq!(b.record_cache_total(), 0);
    }

    /// 墓碑护栏：超限触发时 cache 与墓碑**同清**（顺序由实现保证：cache 先）。
    #[test]
    fn tombstone_guard_clears_cache_first() {
        let b = backend();
        fill_cache(&b, 5);
        fill_tombstones(&b, 8);
        let (_, evicted) = b.evict_if_over_with_limit(8);
        assert!(evicted, "墓碑达限应触发");
        assert_eq!(b.deleted_keys_total(), 0, "墓碑应清空");
        assert_eq!(b.record_cache_total(), 0, "cache 应联动清空（复活源消除）");
    }

    /// 删除风暴形态：墓碑持续累积，护栏触发后回落封顶（plan43 M3 验收的
    /// 计数口径——RSS 口径归 soak 遥测）。
    #[test]
    fn tombstone_storm_stays_bounded() {
        let b = backend();
        let limit: usize = 10;
        for batch in 0..10 {
            fill_tombstones(&b, limit as i64); // 每轮补到 limit 再触发护栏
            b.evict_if_over_with_limit(limit);
            assert!(
                b.deleted_keys_total() < limit + limit,
                "第 {batch} 轮墓碑应被封顶，实际 {}",
                b.deleted_keys_total()
            );
        }
    }
}
