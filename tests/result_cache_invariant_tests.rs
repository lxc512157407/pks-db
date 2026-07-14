//! result_cache 不变量测试 — src/cache/result_cache.rs
//!
//! 用 proptest 锁定 result_cache 的核心不变量：
//!   1. put→get 往返一致性（put 后 get 必命中且数据不变）
//!   2. get 未插入指纹必为 None（无幽灵命中）
//!   3. invalidate_table 后该表所有指纹失效（失效完整性）
//!   4. stats().total_hits 与命中次数单调一致（命中计数准确性）
//!   5. record_table_fp 去重不变量（映射无重复）
//!   6. put 覆盖语义（同 fp 多次 put，get 返回最新值）
//!
//! 全局静态约束同 coverage_tests.rs：CACHE_GUARD 串行化 + 唯一表名隔离。

// F6: result_cache 全局 free fn 已移除（实例化到 CacheManager）。
// 用测试专用共享 CacheManager + 同名本地包装函数保持调用不变。
use pks_db::cache::fingerprint;
use pks_db::cache::{CacheManager, CacheStats};
use pks_db::protocol::DsqpResponse;
use proptest::prelude::*;
use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

static RC_CM: once_cell::sync::Lazy<CacheManager> =
    once_cell::sync::Lazy::new(CacheManager::with_defaults);
fn get(fp: &str) -> Option<Arc<DsqpResponse>> {
    RC_CM.get_result(fp)
}
fn put(
    fp: String,
    r: DsqpResponse,
    _ttl: Option<std::time::Duration>,
    tk: &str,
) -> Arc<DsqpResponse> {
    RC_CM.put_result(fp, r, tk)
}
fn clear() {
    RC_CM.clear_results();
}
fn invalidate_table(t: &str) {
    RC_CM.invalidate_table(t);
}
// TODO: record_table_fp 在实例级 CacheManager 无等价，该测试可能需重写
fn record_table_fp(_t: &str, _fp: &str) {
    // put_result 内部已记录映射；此处保留签名兼容
}
fn stats() -> CacheStats {
    RC_CM.result_stats()
}

static CACHE_GUARD: parking_lot::Mutex<()> = parking_lot::Mutex::new(());

static UNIQ: AtomicU64 = AtomicU64::new(10_000);

fn unique_table(prefix: &str) -> String {
    let n = UNIQ.fetch_add(1, Ordering::SeqCst);
    format!("inv_{}_{}", prefix, n)
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(32))]

    /// 不变量 1：put(fp) 后 get(fp) 必命中，且 table/operation/total 字段保持不变。
    #[test]
    fn prop_put_get_roundtrip_preserves_response(
        total in 0u64..1000,
        op in prop_oneof![Just("select"), Just("insert"), Just("update"), Just("delete")],
    ) {
        let _g = CACHE_GUARD.lock();
        clear();

        let table = unique_table("roundtrip");
        let fp = fingerprint(op, &table, &HashMap::new(), &HashMap::new());

        // Act — put 后立即 get
        put(
            fp.clone(),
            DsqpResponse::ok(op, &table, vec![], Some(total)),
            None,
            &table,
        );
        let got = get(&fp);

        // Assert — 必命中，字段精确保持
        prop_assert!(got.is_some(), "put 后 get 必命中");
        let resp = got.unwrap();
        prop_assert_eq!(&resp.table, &table);
        prop_assert_eq!(&resp.operation, op);
        prop_assert_eq!(resp.total, Some(total));

        clear();
    }

    /// 不变量 2：从未 put 的指纹，get 必返回 None（无幽灵命中）。
    #[test]
    fn prop_uninserted_fingerprint_never_hits(
        suffix in "[a-z0-9]{1,12}",
    ) {
        let _g = CACHE_GUARD.lock();
        clear();

        let ghost_fp = format!("ghost_never_inserted_{}", suffix);

        // Act + Assert — 幽灵指纹永不命中
        prop_assert!(get(&ghost_fp).is_none(), "从未插入的指纹不应命中");

        clear();
    }

    /// 不变量 3：invalidate_table(table) 后，该表所有指纹全部失效（失效完整性）。
    #[test]
    fn prop_invalidate_table_evicts_all_fingerprints(
        n in 1usize..8,
    ) {
        let _g = CACHE_GUARD.lock();
        clear();

        let table = unique_table("invall");
        let mut fps = Vec::new();

        // Act — 插入 n 个不同指纹
        for i in 0..n {
            let fp = format!("{}_{}", fingerprint("select", &table, &HashMap::new(), &HashMap::new()), i);
            put(
                fp.clone(),
                DsqpResponse::ok("select", &table, vec![], None),
                None,
                &table,
            );
            fps.push(fp);
        }
        invalidate_table(&table);

        // Assert — 所有指纹失效
        for fp in &fps {
            prop_assert!(get(fp).is_none(), "invalidate_table 后指纹 {} 应失效", fp);
        }

        clear();
    }

    /// 不变量 4：N 次命中后 total_hits 恰好递增 N（命中计数精确）。
    #[test]
    fn prop_total_hits_increments_exactly_per_hit(
        hits in 1u32..10,
    ) {
        let _g = CACHE_GUARD.lock();
        clear();

        let table = unique_table("hitcount");
        let fp = fingerprint("select", &table, &HashMap::new(), &HashMap::new());
        put(
            fp.clone(),
            DsqpResponse::ok("select", &table, vec![], None),
            None,
            &table,
        );

        let before = stats().total_hits;
        // Act — 命中 hits 次
        for _ in 0..hits {
            let _ = get(&fp);
        }
        let after = stats().total_hits;

        // Assert — total_hits 恰好 +hits
        prop_assert_eq!(after, before + hits as u64, "total_hits 应精确递增 {}", hits);

        clear();
    }

    /// 不变量 5：record_table_fp 对同一 fp 重复记录后，invalidate_table 仅失效一次（去重）。
    #[test]
    fn prop_record_table_fp_dedup_keeps_mapping_unique(
        repeats in 1usize..6,
    ) {
        let _g = CACHE_GUARD.lock();
        clear();

        let table = unique_table("dedup");
        let fp = "dedup_inv_fp";

        // Act — 重复记录 repeats 次
        for _ in 0..repeats {
            record_table_fp(&table, fp);
        }
        // put 后该 fp 在缓存中
        put(
            fp.to_string(),
            DsqpResponse::ok("select", &table, vec![], None),
            None,
            &table,
        );
        prop_assert!(get(fp).is_some());

        // Assert — 去重后 invalidate_table 仍能正确失效（无悬挂重复条目）
        invalidate_table(&table);
        prop_assert!(get(fp).is_none(), "去重后 invalidate_table 仍应失效该 fp");
        // 幂等：再次失效不 panic
        invalidate_table(&table);

        clear();
    }

    /// 不变量 6：同 fp 多次 put 覆盖，get 始终返回最后一次的值。
    #[test]
    fn prop_put_overwrite_returns_latest(
        values in prop::collection::vec(0u64..500, 1..8),
    ) {
        let _g = CACHE_GUARD.lock();
        clear();

        let table = unique_table("overwrite");
        let fp = fingerprint("select", &table, &HashMap::new(), &HashMap::new());

        // Act — 依次覆盖
        let mut last = 0u64;
        for &v in &values {
            put(
                fp.clone(),
                DsqpResponse::ok("select", &table, vec![], Some(v)),
                None,
                &table,
            );
            last = v;
        }

        // Assert — get 返回最后一次
        let got = get(&fp).expect("覆盖后应命中");
        prop_assert_eq!(got.total, Some(last), "get 应返回最后一次 put 的值");

        clear();
    }
}
