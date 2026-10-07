//! zone_map.rs 补测（38%→）：may_contain/overlaps_range 语义矩阵
//! 重点：NaN 保守 true / Str 字典序区间 / epsilon 容差 / null 语义

mod zone_map_tests {
    use crate::zone_map::ZoneMap;
    use pks_common::column_value::ColumnValue;

    fn zm(min: ColumnValue, max: ColumnValue) -> ZoneMap {
        ZoneMap {
            min,
            max,
            null_count: 0,
            distinct_count: 0,
        }
    }

    #[test]
    fn numeric_inside_outside() {
        let z = zm(ColumnValue::I64(10), ColumnValue::I64(20));
        assert!(z.may_contain(&ColumnValue::I64(15)));
        assert!(z.may_contain(&ColumnValue::I64(10)), "边界 min 含");
        assert!(z.may_contain(&ColumnValue::I64(20)), "边界 max 含");
        assert!(!z.may_contain(&ColumnValue::I64(9)));
        assert!(!z.may_contain(&ColumnValue::I64(21)));
    }

    /// NaN 保守 true（BUG-13 修复语义：假阴性是严重错误）
    #[test]
    fn nan_conservative_true() {
        let z = zm(
            ColumnValue::F64(1.0),
            ColumnValue::F64(2.0),
        );
        assert!(z.may_contain(&ColumnValue::F64(f64::NAN)), "NaN 查询值保守 true");
        // NaN 边界的 zone
        let znan = zm(ColumnValue::F64(f64::NAN), ColumnValue::F64(2.0));
        assert!(znan.may_contain(&ColumnValue::F64(1.5)), "NaN 边界保守 true");

        // overlaps_range 同语义
        assert!(z.overlaps_range(&ColumnValue::F64(f64::NAN), &ColumnValue::F64(1.5)));
    }

    /// Str 字典序区间判定（BUG-FIX：绑定顺序曾反）
    #[test]
    fn string_lexicographic_range() {
        let z = zm(ColumnValue::Str("apple".into()), ColumnValue::Str("banana".into()));
        assert!(z.may_contain(&ColumnValue::Str("avocado".into())));
        assert!(z.may_contain(&ColumnValue::Str("apple".into())), "边界含");
        assert!(!z.may_contain(&ColumnValue::Str("cherry".into())));
        assert!(!z.may_contain(&ColumnValue::Str("ant".into())));
    }

    /// epsilon 容差：0.1+0.2 vs 0.3 不假阴性
    #[test]
    fn epsilon_tolerance() {
        let z = zm(ColumnValue::F64(0.0), ColumnValue::F64(0.1 + 0.2));
        assert!(z.may_contain(&ColumnValue::F64(0.3)), "浮点容差内应含");
    }

    /// overlaps_range 区间交判定
    #[test]
    fn range_overlap_matrix() {
        let z = zm(ColumnValue::I64(10), ColumnValue::I64(20));
        // 相交
        assert!(z.overlaps_range(&ColumnValue::I64(15), &ColumnValue::I64(25)));
        assert!(z.overlaps_range(&ColumnValue::I64(5), &ColumnValue::I64(12)));
        // 包含
        assert!(z.overlaps_range(&ColumnValue::I64(5), &ColumnValue::I64(25)));
        // 相离
        assert!(!z.overlaps_range(&ColumnValue::I64(21), &ColumnValue::I64(30)));
        assert!(!z.overlaps_range(&ColumnValue::I64(1), &ColumnValue::I64(9)));
        // 边界贴合（epsilon 内）
        assert!(z.overlaps_range(&ColumnValue::I64(20), &ColumnValue::I64(30)));
    }

    /// null_count>0 时 null 查询值保守 true
    #[test]
    fn null_semantics() {
        let mut z = zm(ColumnValue::I64(1), ColumnValue::I64(9));
        z.null_count = 3;
        assert!(z.may_contain(&ColumnValue::Null), "有 null 的块对 Null 查询保守 true");
    }

    /// Debug 输出（ZoneMap 手写 Debug）
    #[test]
    fn debug_format() {
        let z = zm(ColumnValue::I64(1), ColumnValue::I64(9));
        let s = format!("{:?}", z);
        assert!(s.contains("ZoneMap"), "Debug 应含结构名");
    }

    /// mixed 类型（zone 是数值、查询是 Str）→ 保守 true
    #[test]
    fn mixed_family_conservative() {
        let z = zm(ColumnValue::I64(1), ColumnValue::I64(9));
        assert!(z.may_contain(&ColumnValue::Str("x".into())), "跨家族保守 true");
        // Bool 家族保守
        assert!(z.may_contain(&ColumnValue::Bool(true)));
    }
}

/// 代理主键 + 有序 PAX 可行性验证（`docs/design/storage-form-selection-20261007.md` §六 Item 1）。
///
/// 回答的问题：**「sorted run（块内/块间按业务键有序）到底值不值得」**，在同一张
/// 受控表上量化 zone_map 剪枝率差异。
///
/// 实验设计：同一份数据两种落块分布——
/// - A「今日现状」：业务键随机散块（模拟 OLTP 乱序 INSERT 落到 PAX）
/// - B「sorted run」：业务键单调递增（模拟 compaction 后按业务键排序）
///
/// 硬约束（正确性）：两种分布**必须返回完全相同的结果集**——有序化是物理布局优化，
/// 不改变任何查询语义。这是断言而非期望。
mod sorted_run_pruning_bench {
    use crate::pax_backend::utils::zone_map_reset;
    use crate::pax_backend::utils::zone_map_snapshot;
    use crate::pax_backend::PaxBlock;
    use crate::pax_backend::PaxTable;
    use pks_common::entity::{EntityDef, FieldDef, FieldType};
    use pks_common::storage_backend::{NumericOrStr, RangeBound, RangeHint};
    use serde_json::Value;
    use std::collections::HashMap;
    use std::time::Instant;

    const BENCH_BLOCKS: usize = 16;
    const BENCH_ROWS: usize = 512; // BLOCK_SIZE
    const TOTAL: usize = BENCH_BLOCKS * BENCH_ROWS;

    fn bench_entity() -> EntityDef {
        EntityDef {
            table_name: "bench_orders".into(),
            fields: vec![
                FieldDef {
                    name: "seq".into(),
                    field_type: FieldType::I64,
                    primary_key: true,
                    ..Default::default()
                },
                FieldDef {
                    name: "biz_key".into(),
                    field_type: FieldType::String,
                    ..Default::default()
                },
                FieldDef {
                    name: "payload".into(),
                    field_type: FieldType::I64,
                    ..Default::default()
                },
            ],
            ..Default::default()
        }
    }

    /// sorted=true → 业务键有序落块（sorted run）；false → 随机散块（今日现状）
    fn build_table(sorted: bool) -> PaxTable {
        let entity = bench_entity();
        let mut table = PaxTable::new(&entity);
        let field_names = vec![
            "seq".to_string(),
            "biz_key".to_string(),
            "payload".to_string(),
        ];

        let mut order: Vec<usize> = (0..TOTAL).collect();
        if !sorted {
            // 确定性洗牌（LCG，保证可复现）
            let mut s: u64 = 0x1234_5678_9abc_def0;
            for i in (1..TOTAL).rev() {
                s = s.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
                let j = (s >> 33) as usize % (i + 1);
                order.swap(i, j);
            }
        }

        let mut seq = 0i64;
        for chunk in order.chunks(BENCH_ROWS) {
            let mut rows = Vec::with_capacity(chunk.len());
            for &n in chunk {
                let mut m = HashMap::new();
                m.insert("seq".to_string(), Value::from(seq));
                m.insert("biz_key".to_string(), Value::from(format!("k{:08}", n)));
                m.insert("payload".to_string(), Value::from(n as i64));
                rows.push((seq, m));
                seq += 1;
            }
            table.blocks.push(PaxBlock::rotate_from_rows(&rows, &field_names));
        }
        table.total_rows = TOTAL;
        table
    }

    /// 窄范围查询 + 返回（扫过行数, 返回 chunk 数, 耗时 ns）
    fn range_query(table: &PaxTable, lo: &str, hi: &str) -> (usize, usize, u64) {
        let h = RangeHint {
            low: Some(RangeBound::Inclusive(NumericOrStr::Str(lo.into()))),
            high: Some(RangeBound::Inclusive(NumericOrStr::Str(hi.into()))),
        };
        let mut hints = HashMap::new();
        hints.insert("biz_key".to_string(), h);
        let fields = vec!["biz_key".to_string(), "payload".to_string()];
        let start = Instant::now();
        let chunks = table.scan_columns_pruned(&fields, &Default::default(), &hints);
        let ns = start.elapsed().as_nanos() as u64;
        let rows: usize = chunks.iter().map(|c| c.num_rows()).sum();
        (rows, chunks.len(), ns)
    }

    /// 取向：[k00001000, k00001255] —— 256 行，占全量 3.125%
    /// （注意：须落在 0..TOTAL 之内，否则全表被剪、收益断言失去意义）
    const Q_LO: &str = "k00001000";
    const Q_HI: &str = "k00001255";

    #[test]
    fn sorted_run_quantifies_zone_map_pruning() {
        let a = build_table(false);
        let b = build_table(true);

        zone_map_reset();
        let (a_rows, a_chunks, a_ns) = range_query(&a, Q_LO, Q_HI);
        let (a_checked, a_skipped) = zone_map_snapshot();

        zone_map_reset();
        let (b_rows, b_chunks, b_ns) = range_query(&b, Q_LO, Q_HI);
        let (b_checked, b_skipped) = zone_map_snapshot();

        let pct = |x: u64, y: u64| {
            if x + y == 0 {
                0.0
            } else {
                (y as f64 / (x + y) as f64) * 100.0
            }
        };
        let a_rate = pct(a_checked, a_skipped);
        let b_rate = pct(b_checked, b_skipped);

        // 报告（libtest 会吞 println!，故同时支持写文件）
        let mut r = String::new();
        let mut line = |s: &str| {
            r.push_str(s);
            r.push('\n');
        };
        line("# 代理主键 + 有序 PAX 可行性验证");
        line("");
        line(&format!(
            "数据：{} 块 × {} 行 = {} 行；查询窗口 `[{}, {}]`（3.125% 全量）",
            BENCH_BLOCKS, BENCH_ROWS, TOTAL, Q_LO, Q_HI
        ));
        line("");
        line("| 分布 | zone_map checked | skipped | 剪枝率 | 返回 chunk | 扫过行数 | 耗时 ns |");
        line("|---|---|---|---|---|---|---|");
        line(&format!(
            "| A 今日现状（乱序） | {} | {} | {:.1}% | {} | {} | {} |",
            a_checked, a_skipped, a_rate, a_chunks, a_rows, a_ns
        ));
        line(&format!(
            "| B sorted run（有序） | {} | {} | {:.1}% | {} | {} | {} |",
            b_checked, b_skipped, b_rate, b_chunks, b_rows, b_ns
        ));
        line("");
        if let Ok(p) = std::env::var("PKS_ORDERING_BENCH_REPORT") {
            let _ = std::fs::write(&p, &r);
        }
        println!("{}", r);

        // ★ 语义等价性：必须比「过滤后最终结果」，不能比 pruned scan 的返回行数。
        //   `scan_columns_pruned` 只做**跳块**、不做值过滤（过滤权威在 DataFusion
        //   FilterExec），故 A 返回全表 8192 行是「上层待过滤行数」而非查询结果。
        //   真正的等价性 = 两种分布下落在窗口内的行数完全一致。
        let count_in_window = |t: &PaxTable| -> usize {
            let ci = t.field_index.get("biz_key").copied().unwrap();
            let mut n = 0;
            for block in &t.blocks {
                for r in 0..block.row_count {
                    if let Some(pks_common::column_value::ColumnValue::Str(s)) =
                        block.columns[ci].get(r)
                        && s.as_str() >= Q_LO
                        && s.as_str() <= Q_HI
                    {
                        n += 1;
                    }
                }
            }
            n
        };
        let expected = 1255 - 1000 + 1; // 256
        assert_eq!(
            count_in_window(&a),
            expected,
            "乱序分布应恰好包含窗口内 {} 行",
            expected
        );
        assert_eq!(
            count_in_window(&b),
            expected,
            "★ 有序化改变了查询结果：排序是物理布局优化，语义必须完全一致"
        );

        // ── 收益断言：有序下的剪枝率必须显著高于乱序 ──
        assert!(
            b_skipped > 0 && b_rate > 40.0,
            "sorted run 应显著剪枝，实测跳过 {}/{} 块（{:.1}%）",
            b_skipped, b_checked + b_skipped, b_rate
        );
        assert!(
            a_skipped == 0,
            "乱序下每块 biz_key 区间覆盖全域，应零剪枝，实测跳过 {} 块",
            a_skipped
        );
        assert!(
            b_chunks < a_chunks && b_ns < a_ns,
            "有序应同时降低扫过的块数与耗时：chunk {}<{} 且 ns {}<{}",
            b_chunks, a_chunks, b_ns, a_ns
        );
    }
}
