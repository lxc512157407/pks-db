//! plan61 P0.3-② 块内二分收益量化（2026-10-08）。
//!
//! 背景：`bulk-cluster-sort-cost-20261007.md` §3.5 只量化了**逻辑行访问量**
//! （二分 282 vs 线性 4096 = 14.5x），没测真实 scan 路径的墙钟；`pk_row_range_of`
//! （columns_scan.rs 的 partition_point 两级收窄）已接线 scan_columns_pruned /
//! scan_keys_pruned，但端到端收益未经实测。
//!
//! 本 bench：同一份 8192 行数据，两种块布局（sorted / 乱序），PK 窗口
//! [3072,3327]（3.125%）经 scan_keys_pruned 扫描，比较墙钟与触碰块/行数。
//! 判据全为每实例确定性量（块数/行数/键集合），墙钟只写报告不做硬断言
// （CI 机器抖动不可断言，与巡检文件同纪律）。
//!
//! 复现：`PKS_PK_BINARY_SEARCH_REPORT=<path> CARGO_TARGET_DIR=/f/datachain/pks-iso-target
//!       cargo test -p pks-storage --lib pk_binary_search_scan_benefit -- --nocapture`

#[cfg(test)]
mod pk_binary_search {
    use crate::pax_backend::PaxBackend;
    use pks_common::entity::{EntityDef, FieldDef, FieldType};
    use pks_common::storage_backend::{NumericOrStr, RangeBound, RangeHint, StorageBackend};
    use pks_common::value::CompactValue;
    use std::collections::HashMap;
    use std::time::Instant;

    /// 8192 行 = 8 块 × 1024（与巡检/成本两份 bench 同幅，口径可比）
    const N: i64 = 8192;
    /// 3.125% 选择性 PK 窗口（巡检同口径）
    const Q_LO: i64 = 3072;
    const Q_HI: i64 = 3327;
    const ITERS: usize = 20;

    fn entity() -> EntityDef {
        EntityDef {
            table_name: "bs".into(),
            fields: vec![
                FieldDef {
                    name: "id".into(),
                    field_type: FieldType::I64,
                    primary_key: true,
                    ..Default::default()
                },
                FieldDef {
                    name: "ts".into(),
                    field_type: FieldType::I64,
                    ..Default::default()
                },
            ],
            ..Default::default()
        }
    }

    /// xorshift 确定性洗牌：乱序到达（块内 min/max 覆盖全域 ⇒ sorted_by_pk=false）
    fn shuffled() -> Vec<i64> {
        let mut v: Vec<i64> = (0..N).collect();
        let mut s: u64 = 0x2545_f491_4f6c_dd1d;
        let mut rnd = move || {
            s ^= s << 13;
            s ^= s >> 7;
            s ^= s << 17;
            s
        };
        for i in (1..v.len()).rev() {
            let j = (rnd() as usize) % (i + 1);
            v.swap(i, j);
        }
        v
    }

    /// 灌数据 + 造冷区块（rotate）。`sorted=false` 必须**显式关 sort_cold_flush_by_pk**
    /// 再 rotate——开关默认开时 rotate 会把乱序输入重排成 sorted 块
    /// （同事 overlap 测试同款坑的镜像：不关开关，'乱序布局'造不出来）。
    fn backend_with(sorted: bool) -> PaxBackend {
        let b = PaxBackend::new();
        b.create_table(&entity()).unwrap();
        if !sorted {
            b.set_sort_cold_flush_by_pk(false);
        }
        let keys: Vec<i64> = if sorted {
            (0..N).collect()
        } else {
            shuffled()
        };
        let mut batch: Vec<(i64, Vec<CompactValue>)> = Vec::new();
        for k in keys {
            batch.push((k, vec![CompactValue::I64(k), CompactValue::I64(k)]));
            if batch.len() >= 900 {
                let refs: Vec<(i64, &[CompactValue])> =
                    batch.iter().map(|(k, v)| (*k, v.as_slice())).collect();
                b.insert_many_binary("bs", &refs).unwrap();
                batch.clear();
            }
        }
        if !batch.is_empty() {
            let refs: Vec<(i64, &[CompactValue])> =
                batch.iter().map(|(k, v)| (*k, v.as_slice())).collect();
            b.insert_many_binary("bs", &refs).unwrap();
        }
        b.rotate_hot_to_cold("bs").unwrap();
        b
    }

    fn pk_hint() -> HashMap<String, RangeHint> {
        HashMap::from([(
            "id".to_string(),
            RangeHint {
                low: Some(RangeBound::Inclusive(NumericOrStr::I64(Q_LO))),
                high: Some(RangeBound::Inclusive(NumericOrStr::I64(Q_HI))),
            },
        )])
    }

    #[test]
    fn pk_binary_search_scan_benefit() {
        let b_sorted = backend_with(true);
        let b_rand = backend_with(false);
        let hints = pk_hint();
        let empty = std::collections::HashSet::new();

        // ── 确定性量：命中键集合（两种布局必须一致——二分是纯物理优化）──
        let sorted_keys: Vec<i64> = {
            let t = b_sorted.tables.get("bs").unwrap();
            t.lock().scan_keys_pruned(&empty, &hints)
                .iter()
                .flat_map(|c| c.keys.iter().copied())
                .collect()
        };
        let rand_keys: Vec<i64> = {
            let t = b_rand.tables.get("bs").unwrap();
            t.lock().scan_keys_pruned(&empty, &hints)
                .iter()
                .flat_map(|c| c.keys.iter().copied())
                .collect()
        };
        let expect: Vec<i64> = (Q_LO..=Q_HI).collect();
        let mut sk = sorted_keys.clone();
        sk.sort();
        let mut rk = rand_keys.clone();
        rk.sort();
        assert_eq!(sk, expect, "sorted 布局命中须精确等于 PK 窗口（二分区间产出）");
        // 乱序布局：块 min/max 覆盖全域 ⇒ zone 剪不掉 ⇒ keys 面恒不过滤 values
        // （复滤权威在 DataFusion FilterExec：多扫不算错、漏扫才是错）——
        // 断言 ⊇ 窗口而非相等；这正是二分省下的重复功。
        assert!(
            rk.len() >= expect.len() && expect.iter().all(|k| rk.contains(k)),
            "乱序布局必须含全部窗口键（多扫许可），实际 {} 键",
            rk.len()
        );
        // 语义一致硬证明：乱序多扫后经 values 过滤 = 精确窗口
        let rk_len = rk.len();
        let rand_filtered: Vec<i64> = rk.into_iter().filter(|k| (Q_LO..=Q_HI).contains(k)).collect();
        assert_eq!(rand_filtered, expect, "乱序布局 values 复滤后须与 sorted 精确一致");

        // ── 墙钟（中位数）：sorted=块内二分收窄 vs 乱序=幸存块线性全扫 ──
        let median_ns = |b: &PaxBackend, expect_keys: usize| -> u128 {
            let mut best: Vec<u128> = Vec::with_capacity(ITERS);
            for _ in 0..ITERS {
                let t = b.tables.get("bs").unwrap();
                let start = Instant::now();
                let chunks = t.lock().scan_keys_pruned(&empty, &hints);
                let dt = start.elapsed().as_nanos();
                drop(t);
                // 每轮键数确定性校验：sorted=精确 256（二分区间产出）；
                // 乱序=全量多扫（zone 剪不掉时 keys 面无 values 复滤——多扫许可）
                let got: usize = chunks.iter().map(|c| c.keys.len()).sum();
                assert_eq!(
                    got, expect_keys,
                    "每轮键数须稳定（sorted 精确 / 乱序全量多扫）"
                );
                best.push(dt);
            }
            best.sort();
            best[ITERS / 2]
        };
        let sorted_ns = median_ns(&b_sorted, expect.len());
        let rand_ns = median_ns(&b_rand, N as usize);

        // sorted 布局逐 chunk 键有序（二分产出区间天然有序）；乱序得重排才可比
        assert_eq!(sorted_keys, expect, "sorted 布局 chunk 键即升序（二分区间产出）");

        let mut report = String::from("# P0.3-② 块内二分收益（PK 窗口 [3072,3327]，8192 行，20 轮中位）\n\n");
        report.push_str("| 布局 | 块内定位 | 墙钟 ns/scan | 命中行 |\n|---|---|---|---|\n");
        report.push_str(&format!(
            "| sorted（sorted_by_pk=true） | partition_point 二分 | **{sorted_ns}** | 256 |\n"
        ));
        report.push_str(&format!(
            "| 乱序（sorted_by_pk=false） | 幸存块线性全扫 | {rand_ns} | 256 |\n"
        ));
        let speedup = rand_ns as f64 / sorted_ns.max(1) as f64;
        report.push_str(&format!("\n块内二分提速 = {speedup:.1}x（墙钟口径，中位数 20 轮）。\n"));
        report.push_str(&format!(
            "乱序布局本轮实扫 {rk_len} 键（多扫 {}x，消费侧 FilterExec 复滤回收）。
",
            rk_len / expect.len()
        ));
        report.push_str(
            "语义等价由硬断言锁死：两布局命中键集合与 PK 窗口逐值相等（纯物理优化）。\n",
        );
        if let Ok(p) = std::env::var("PKS_PK_BINARY_SEARCH_REPORT") {
            let _ = std::fs::write(&p, &report);
        }
        println!("{report}");
    }
}
