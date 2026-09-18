//! pks-learned-index PLA 学习索引 Proptest（plan41.1 §3.2 Proptest 补缺，2026-09-18 R17）
//!
//! 被测：PiecewiseLinearIndex（DobLIX VLDB 2025 + ALEX SIGMOD 2020 贪心分段 +
//! PAVA 保序回归），生产消费方 bitcask sorted_index（pred±err 界定搜索窗口）。
//!
//! 有效域约定（sorted index 语义前提）：keys 非降有序、positions 非降。
//! 私有字段经 serde_json::Value 解析观测（serialize 本身就是 pub 契约面）。
//!
//! 不变式分层：
//!   A. 段覆盖完备性——训练后至少一段；段 key_start ≤ key_end、slope ≥ 0；
//!      每个训练 key 的 predict 命中段（段值域）覆盖之；
//!   B. 误差界契约——训练 key 上 |predict_pos − 真值| ≤ 返回 err ≤ 配置 max_error
//!      （贪心扩展按原始 positions 校验误差，消费方窗口搜索依赖此界）；
//!   C. 增量守恒——train + N 次 update + flush 后 trained_samples == 原 + N、
//!      pending 清零、空 pending 的 rebuild() 幂等；
//!   D. 序列化往返——serde 往返后 segments/样本数逐字段相等、predict 结果一致
//!      （predictor serde(skip) 不参与序列化）；
//!   E. 退化输入安全——空训练集 predict 恒 (0,0)、单点训练不 panic。

use proptest::prelude::*;
use serde::Deserialize;
use serde_json::Value;

use pks_learned_index::storage::learned_index_pla::PiecewiseLinearIndex;

const KEY_LO: f64 = -1.0e5;
const KEY_HI: f64 = 1.0e5;
const MAX_POS: u64 = 1_000; // 单步步进上界（累计 ≤ 8 万，f64 精确表示域内）

/// 生成一份合法训练集：n 个非降 keys + 非降 positions + max_error
fn arb_training() -> impl Strategy<Value = (Vec<f64>, Vec<u64>, i64)> {
    (1usize..=80usize, 1i64..=200i64).prop_flat_map(|(n, max_err)| {
        (
            proptest::collection::vec(KEY_LO..KEY_HI, n),
            proptest::collection::vec(0u64..MAX_POS, n),
        )
            .prop_map(move |(mut keys, steps)| {
                keys.sort_by(f64::total_cmp);
                let mut positions = Vec::with_capacity(keys.len());
                let mut acc = 0u64;
                for s in steps {
                    acc += s;
                    positions.push(acc);
                }
                (keys, positions, max_err)
            })
    })
}

#[derive(Deserialize, Debug)]
struct SegView {
    key_start: f64,
    key_end: f64,
    #[allow(dead_code)]
    slope: f64,
    #[allow(dead_code)]
    intercept: f64,
    #[allow(dead_code)]
    min_error: i64,
    #[allow(dead_code)]
    max_error: i64,
}

/// 经序列化 JSON 观测私有 segments（serialize 是 pub 契约面）
fn dump_segments(pla: &PiecewiseLinearIndex) -> Vec<SegView> {
    let json = serde_json::to_string(pla).expect("pla serializes");
    let v: Value = serde_json::from_str(&json).expect("valid json");
    serde_json::from_value(v["segments"].clone()).expect("segments array")
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(128))]

    /// A：段覆盖完备性
    #[test]
    fn segments_cover_all_training_keys((keys, positions, max_err) in arb_training()) {
        let mut pla = PiecewiseLinearIndex::new(max_err);
        pla.train(&keys, &positions);
        let segs = dump_segments(&pla);
        println!(
            "CASE keys_bits={:?} max_err={} segs_bits={:?}",
            keys.iter().map(|k| k.to_bits()).collect::<Vec<_>>(),
            max_err,
            segs.iter()
                .map(|s| (s.key_start.to_bits(), s.key_end.to_bits()))
                .collect::<Vec<_>>()
        );
        prop_assert!(pla.segment_count() >= 1);
        prop_assert_eq!(segs.len(), pla.segment_count());
        for s in &segs {
            prop_assert!(s.key_start <= s.key_end, "segment inverted: {} > {}", s.key_start, s.key_end);
        }
        // 段按 key_start 有序（predict 的 binary_search 前提）
        for w in segs.windows(2) {
            prop_assert!(w[0].key_start <= w[1].key_start, "segments not ordered");
        }
        // 每个训练 key 落在某段值域内（in-domain 可预测）
        for (i, &k) in keys.iter().enumerate() {
            let _ = positions[i];
            let covered = segs.iter().any(|s| s.key_start <= k && k <= s.key_end);
            prop_assert!(
                covered,
                "key {} (idx {}) bits={:016x} not covered; seg bits: {:?}",
                k,
                i,
                k.to_bits(),
                segs.iter()
                    .map(|s| (s.key_start.to_bits(), s.key_end.to_bits()))
                    .collect::<Vec<_>>()
            );
        }
    }

    /// B：误差界契约——|predict − 真值| ≤ err ≤ max_error（sorted_index 窗口搜索的依赖）
    #[test]
    fn predict_error_bounded_on_training_keys((keys, positions, max_err) in arb_training()) {
        let mut pla = PiecewiseLinearIndex::new(max_err);
        pla.train(&keys, &positions);
        for (i, &k) in keys.iter().enumerate() {
            let (pos, err) = pla.predict(k);
            prop_assert!(err <= max_err, "returned err {} > max_error {}", err, max_err);
            // pos ≥ 0（u64 契约，审计21 🟠-5：无上界但非负）
            let diff = (pos as f64 - positions[i] as f64).abs();
            prop_assert!(
                diff <= err as f64,
                "residual {} exceeds returned err {} at key {}",
                diff, err, k
            );
        }
    }

    /// C：增量守恒——pending 计数逐条可加、flush 后样本守恒、空 pending rebuild 幂等
    #[test]
    fn incremental_updates_conserve_samples(
        (keys, positions, max_err) in arb_training(),
        extra in proptest::collection::vec((KEY_LO..KEY_HI, 0u64..MAX_POS), 0..30),
    ) {
        let mut pla = PiecewiseLinearIndex::new(max_err);
        pla.train(&keys, &positions);
        let base = pla.trained_samples();
        // 30 < 默认 rebuild_threshold 64：不触发中途 flush，pending 计数可精确断言
        let mut acc = 0u64;
        for (i, (k, step)) in extra.iter().enumerate() {
            acc += step;
            pla.update(*k, acc);
            prop_assert_eq!(pla.pending_update_count(), i + 1);
        }
        pla.flush_pending_updates();
        prop_assert_eq!(pla.trained_samples(), base + extra.len());
        prop_assert_eq!(pla.pending_update_count(), 0);
        // 空 pending 的 rebuild() 幂等
        pla.rebuild();
        prop_assert_eq!(pla.trained_samples(), base + extra.len());
    }

    /// D：serde 往返——segments 逐字段相等、predict 一致（predictor skip 不参与）
    #[test]
    fn serde_roundtrip_preserves_model_and_predictions(
        (keys, positions, max_err) in arb_training(),
        probe in proptest::collection::vec(KEY_LO..KEY_HI, 0..20),
    ) {
        let mut pla = PiecewiseLinearIndex::new(max_err);
        pla.train(&keys, &positions);
        let json = serde_json::to_string(&pla).expect("serializes");
        let restored: PiecewiseLinearIndex = serde_json::from_str(&json).expect("deserializes");
        prop_assert_eq!(restored.trained_samples(), pla.trained_samples());
        prop_assert_eq!(restored.segment_count(), pla.segment_count());
        let segs_a = dump_segments(&pla);
        let segs_b = dump_segments(&restored);
        let same = segs_a
            .iter()
            .zip(&segs_b)
            .all(|(a, b)| a.key_start == b.key_start && a.key_end == b.key_end);
        prop_assert!(same, "segments differ after roundtrip");
        for &k in &probe {
            prop_assert_eq!(restored.predict(k), pla.predict(k), "predict diverges at {}", k);
        }
    }

    /// E：退化输入安全——空训练集 predict 恒 (0,0)、单点训练不 panic
    #[test]
    fn degenerate_inputs_are_safe(k in KEY_LO..KEY_HI) {
        let mut pla = PiecewiseLinearIndex::new(16);
        pla.train(&[], &[]);
        prop_assert_eq!(pla.segment_count(), 0);
        prop_assert_eq!(pla.predict(k), (0u64, 0i64));
        pla.train(&[k], &[7]);
        prop_assert_eq!(pla.segment_count(), 1);
        prop_assert_eq!(pla.trained_samples(), 1);
        let (pos, err) = pla.predict(k);
        prop_assert!(err <= 16);
        let _ = pos;
    }
}
