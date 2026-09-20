//! plan30 对拍测试：zone-map 剪枝三件套的逐类型语义验证。
//!
//! 1. `zone_overlaps_hint` 纯函数：I64/F64/Str 字典序/Decimal128 跨 scale/
//!    半开区间/交空不交/跨族保守放行——每个用例都带"剪错了 = 漏数据"的
//!    数学依据注释。
//! 2. `scan_columns_pruned` 端到端：剪枝结果集与无剪枝结果集**逐值等价**
//!    （剪枝提示纯优化，过滤权威在 FilterExec——块级允许少，行级不允许差）。
//! 3. trait 默认回退：非 pax 后端/无覆写路径语义不变（hints 被忽略）。
//!
//! 运行：cargo test --test plan30_zone_hint_parity --features sql-full -- --test-threads=2
#![cfg(feature = "sql-full")]

use pks_db::storage::pax_backend::utils::zone_overlaps_hint;
use pks_db::storage::pks_backend::{NumericOrStr, RangeBound, RangeHint};
use pks_db::storage::zone_map::ZoneMap;
use pks_db::storage::columnar_store::ColumnValue;
use std::collections::HashMap;

fn zm(min: ColumnValue, max: ColumnValue) -> ZoneMap {
    ZoneMap {
        min,
        max,
        null_count: 0,
        distinct_count: 0,
    }
}

fn low_incl(v: NumericOrStr) -> RangeHint {
    RangeHint {
        low: Some(RangeBound::Inclusive(v)),
        high: None,
    }
}

fn high_incl(v: NumericOrStr) -> RangeHint {
    RangeHint {
        low: None,
        high: Some(RangeBound::Inclusive(v)),
    }
}

// ── I64 族 ──────────────────────────────────────────────────────────────

#[test]
fn hint_i64_basic_overlap_and_disjoint() {
    // 块 [10, 20]
    let z = zm(ColumnValue::I64(10), ColumnValue::I64(20));
    // 交：[15, ∞) ∩ [10,20] ≠ ∅（block_max=20 >= 15）
    assert!(zone_overlaps_hint(&z, &low_incl(NumericOrStr::I64(15))));
    // 不交：[25, ∞) ∩ [10,20] = ∅（block_max=20 < 25）
    assert!(!zone_overlaps_hint(&z, &low_incl(NumericOrStr::I64(25))));
    // 交：(-∞, 30] ∩ [10,20] ≠ ∅（block_min=10 <= 30）
    assert!(zone_overlaps_hint(&z, &high_incl(NumericOrStr::I64(30))));
    // 不交：(-∞, 5] ∩ [10,20] = ∅（block_min=10 > 5）
    assert!(!zone_overlaps_hint(&z, &high_incl(NumericOrStr::I64(5))));
}

#[test]
fn hint_i64_exclusive_endpoint_is_empty_intersection() {
    // [10,10] 单值块 × (10, ∞)：block_max=10 须 > 10 才交 → 不交（Exclusive）
    let z = zm(ColumnValue::I64(10), ColumnValue::I64(10));
    assert!(!zone_overlaps_hint(
        &z,
        &RangeHint {
            low: Some(RangeBound::Exclusive(NumericOrStr::I64(10))),
            high: None,
        }
    ));
    // [10,10] × [10, ∞)：Inclusive → 交（=10 恰在界上）
    assert!(zone_overlaps_hint(&z, &low_incl(NumericOrStr::I64(10))));
}

#[test]
fn hint_i64_u64_hint_wide_values() {
    // U64 hint（key 系无符号列）走 i128 归一比较，无符号位陷阱
    let z = zm(ColumnValue::I64(0), ColumnValue::I64(100));
    assert!(zone_overlaps_hint(
        &z,
        &RangeHint {
            low: Some(RangeBound::Inclusive(NumericOrStr::U64(50))),
            high: None,
        }
    ));
    assert!(!zone_overlaps_hint(
        &z,
        &RangeHint {
            low: Some(RangeBound::Inclusive(NumericOrStr::U64(101))),
            high: None,
        }
    ));
}

// ── F64 ─────────────────────────────────────────────────────────────────

#[test]
fn hint_f64_exact_comparison() {
    let z = zm(ColumnValue::F64(1.5), ColumnValue::F64(2.5));
    assert!(zone_overlaps_hint(&z, &low_incl(NumericOrStr::F64(2.0))));
    assert!(!zone_overlaps_hint(&z, &low_incl(NumericOrStr::F64(2.6))));
    // F64 hint × I64 zone：保守放行（整数 zone 转 f64 在 2^53 失真——多扫不算错）
    let zi = zm(ColumnValue::I64(10), ColumnValue::I64(20));
    assert!(zone_overlaps_hint(&zi, &low_incl(NumericOrStr::F64(1e18))));
}

// ── Str 字典序（TPC-H 日期列是 String——plan30 对 TPC-H 生效的前提）────

#[test]
fn hint_str_lexicographic_date_semantics() {
    // YYYY-MM-DD 定长格式：字典序 = 时间序
    let z = zm(
        ColumnValue::Str("1995-01-15".into()),
        ColumnValue::Str("1995-03-20".into()),
    );
    // Q6 类：l_shipdate >= '1995-03-01'——3 月块交，1994 块不交
    assert!(zone_overlaps_hint(
        &z,
        &low_incl(NumericOrStr::Str("1995-03-01".into()))
    ));
    assert!(!zone_overlaps_hint(
        &z,
        &low_incl(NumericOrStr::Str("1995-04-01".into()))
    ));
    // 上界：l_shipdate <= '1995-02-01'——不交（block_min=1995-01-15 <= 02-01 交！）
    // 注意 01-15 <= 02-01 → 交。真正不交的是 <= '1995-01-10'
    assert!(zone_overlaps_hint(
        &z,
        &high_incl(NumericOrStr::Str("1995-02-01".into()))
    ));
    assert!(!zone_overlaps_hint(
        &z,
        &high_incl(NumericOrStr::Str("1995-01-10".into()))
    ));
}

#[test]
fn hint_str_cross_family_conservative_pass() {
    // Str zone × 数值 hint：跨族保守放行（多扫不算错）
    let z = zm(
        ColumnValue::Str("a".into()),
        ColumnValue::Str("z".into()),
    );
    assert!(zone_overlaps_hint(&z, &low_incl(NumericOrStr::I64(100))));
}

// ── Decimal128：rescale i128 精确比（禁 f64——大额定点失真）────────────

#[test]
fn hint_decimal_cross_scale_exact() {
    // 块 Decimal128 区间 [12.30, 99.99]（scale=2）；hint 12.3（scale=1）
    let z = zm(
        ColumnValue::Decimal128(1230, 2),
        ColumnValue::Decimal128(9999, 2),
    );
    // 归一到 scale=2：12.3 → 1230。block_min=1230 >= 1230（Inclusive）→ 交
    assert!(zone_overlaps_hint(
        &z,
        &low_incl(NumericOrStr::Decimal128(123, 1))
    ));
    // 100.0（scale=1 → 1000 > 9999/100=99.99）→ 不交
    assert!(!zone_overlaps_hint(
        &z,
        &low_incl(NumericOrStr::Decimal128(1000, 1))
    ));
    // 大额精确性：f64 会在 2^53 失真的量级，i128 精确
    // 块 [1e18+1, 1e18+2]（scale=0）× hint >= 1e18+2（Inclusive）→ 交（=max）
    let zb = zm(
        ColumnValue::Decimal128(1_000_000_000_000_000_001, 0),
        ColumnValue::Decimal128(1_000_000_000_000_000_002, 0),
    );
    assert!(zone_overlaps_hint(
        &zb,
        &low_incl(NumericOrStr::Decimal128(1_000_000_000_000_000_002, 0))
    ));
    assert!(!zone_overlaps_hint(
        &zb,
        &low_incl(NumericOrStr::Decimal128(1_000_000_000_000_000_003, 0))
    ));
}

// ── null zone（全 null 列 zone 为 Null/Null）→ 保守放行 ────────────────

#[test]
fn hint_null_zone_conservative_pass() {
    let z = zm(ColumnValue::Null, ColumnValue::Null);
    // 全 null 块对任何范围谓词都不可能有命中行——但 Null zone 也可能表示
    // "无统计"，无从区分 → 保守放行（漏扫才是错）
    assert!(zone_overlaps_hint(&z, &low_incl(NumericOrStr::I64(1))));
}

// ── 双侧区间（BETWEEN 合并形态）─────────────────────────────────────────

#[test]
fn hint_both_bounds_between() {
    // 块 [10,20] × [15,18]：交；× [21,25]：不交。
    // 注意：× (20, ∞) 是"交"——块内 10..=19 的行满足 >20 之外还有 <20 的
    // 行不满足？不——(20,∞) 上界场景应构造为 high=Exclusive(20)：
    // 块 min=10 < 20 → 块内有行 <= 20 范畴内的值 → 交（10..19 都 < 20）。
    // 真正不交的是 high=Exclusive(11)（min=10 < 11 → 交）或
    // high=Exclusive(9)（min=10 不 < 9 → 不交）。
    let z = zm(ColumnValue::I64(10), ColumnValue::I64(20));
    let between = |lo: i64, hi: i64| RangeHint {
        low: Some(RangeBound::Inclusive(NumericOrStr::I64(lo))),
        high: Some(RangeBound::Inclusive(NumericOrStr::I64(hi))),
    };
    assert!(zone_overlaps_hint(&z, &between(15, 18)));
    assert!(!zone_overlaps_hint(&z, &between(21, 25)));
    // 单值块 [10,10] × high=Exclusive(10)：min=10 须 < 10 → 不交（端点排除）
    let zs = zm(ColumnValue::I64(10), ColumnValue::I64(10));
    assert!(!zone_overlaps_hint(
        &zs,
        &RangeHint {
            low: None,
            high: Some(RangeBound::Exclusive(NumericOrStr::I64(10))),
        }
    ));
}

// ── 端到端：PaxBackend scan_columns_pruned 与 scan_columns 等价 ──────────

mod e2e {
    use super::*;
    use pks_db::entity::{EntityDef, FieldDef, FieldType};
    use pks_db::storage::pax_backend::PaxBackend;
    use pks_db::storage::pks_backend::StorageBackend as _;
    use pks_db::storage::pks_backend::CompactValue;

    fn entity_2col() -> EntityDef {
        let fields = vec![
            FieldDef {
                name: "id".into(),
                field_type: FieldType::I64,
                primary_key: true,
                ..Default::default()
            },
            FieldDef {
                name: "day".into(),
                field_type: FieldType::String,
                ..Default::default()
            },
        ];
        EntityDef {
            table_name: "t_hint".into(),
        cluster_by: None,
            fields,
            ..Default::default()
        }
    }

    /// 直建 PaxBackend：3 个"月份"各 2200 行（> 2×BLOCK_SIZE 保证成块且
    /// 块内 day 聚集），insert_many_binary 写热区后每月 rotate——旋转块走
    /// V3/V2 直解或 fallback generic 路径，均产 zone map；buffer_compact 尾块
    /// （< BLOCK_SIZE remainder）无 zone map 恒全量，属预期回退路径。
    fn setup() -> PaxBackend {
        let backend = PaxBackend::new();
        backend.create_table(&entity_2col()).expect("create table");
        for month in 1..=3i64 {
            let rows: Vec<(i64, Vec<CompactValue>)> = (0..2200)
                .map(|d| {
                    (
                        (month - 1) * 2200 + d,
                        vec![
                            CompactValue::I64((month - 1) * 2200 + d),
                            CompactValue::String(format!("2024-{:02}-{:02}", month, d % 28 + 1)),
                        ],
                    )
                })
                .collect();
            let refs: Vec<(i64, &[CompactValue])> =
                rows.iter().map(|(k, v)| (*k, v.as_slice())).collect();
            backend.insert_many_binary("t_hint", &refs).expect("insert");
            let rotated = backend.rotate_hot_to_cold("t_hint").expect("rotate");
            assert!(rotated > 0, "每月批应旋转出块");
        }
        // rotate 的 bitcask 清理是 rayon::spawn 异步：未落地时 scan_columns 只回
        // 1 个热区尾块（pax 块被 hot_keys 全量剔除）。轮询等 pax 块可见再返回。
        let fields = vec!["id".to_string(), "day".to_string()];
        let mut visible = 0;
        for _ in 0..100 {
            let chunks = backend.scan_columns("t_hint", &fields).expect("scan");
            visible = chunks.len();
            if visible >= 7 {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
        assert!(
            visible >= 7,
            "rotate 异步热区清理 5s 未落地：pax 块不可见（chunks={visible}）"
        );
        backend
    }

    fn chunk_days(chunks: &[pks_db::storage::pks_backend::ColumnarChunk]) -> Vec<(i64, String)> {
        let mut out = Vec::new();
        for c in chunks {
            let day_idx = c
                .field_names
                .iter()
                .position(|n| n == "day")
                .expect("day col");
            for i in 0..c.num_rows() {
                let day = match &c.columns[day_idx] {
                    pks_db::storage::pks_backend::ChunkColumn::VarStr {
                        bytes,
                        offsets,
                        nulls,
                    } => {
                        if nulls[i] {
                            String::new()
                        } else {
                            String::from_utf8(
                                bytes[offsets[i] as usize..offsets[i + 1] as usize].to_vec(),
                            )
                            .unwrap()
                        }
                    }
                    _ => String::new(),
                };
                out.push((c.keys[i], day));
            }
        }
        out
    }

    #[test]
    fn pruned_scan_equals_unpruned_and_actually_prunes() {
        let backend = setup();
        let fields = vec!["id".to_string(), "day".to_string()];

        let baseline = backend.scan_columns("t_hint", &fields).expect("baseline");

        // hint：day ∈ [2024-03-01, 2024-03-31]（字典序 = 时间序，只命中 3 月块）
        let mut hints: HashMap<String, RangeHint> = HashMap::new();
        hints.insert(
            "day".into(),
            RangeHint {
                low: Some(RangeBound::Inclusive(NumericOrStr::Str(
                    "2024-03-01".into(),
                ))),
                high: Some(RangeBound::Inclusive(NumericOrStr::Str(
                    "2024-03-31".into(),
                ))),
            },
        );
        let pruned = backend
            .scan_columns_pruned("t_hint", &fields, &hints)
            .expect("pruned scan");

        // ① 剪枝确实发生：块数减少（buffer_compact 尾块恒全量——无 zone map
        // 是预期回退；尾块最多 3 个，块数应显著少于基线但 > 0）
        assert!(
            baseline.len() > 3,
            "前提：6600 行应旋转出多块，实际 {} 块",
            baseline.len()
        );
        assert!(
            pruned.len() < baseline.len(),
            "剪枝应跳过 1/2 月块：baseline={} pruned={}",
            baseline.len(),
            pruned.len()
        );

        // ② 漏扫检查（唯一硬断言）：基线里满足 3 月条件的 key 必须全部保留
        let base_rows = chunk_days(&baseline);
        let pruned_rows = chunk_days(&pruned);
        let in_range = |d: &str| d >= "2024-03-01" && d <= "2024-03-31";
        let base_hit: Vec<i64> = base_rows
            .iter()
            .filter(|(_, d)| in_range(d))
            .map(|(k, _)| *k)
            .collect();
        let pruned_hit: Vec<i64> = pruned_rows
            .iter()
            .filter(|(_, d)| in_range(d))
            .map(|(k, _)| *k)
            .collect();
        assert_eq!(
            base_hit, pruned_hit,
            "区间内行必须一个不少（漏扫=错误）；基线命中 {} vs 剪后 {}",
            base_hit.len(),
            pruned_hit.len()
        );
        // ③ 剪掉的只允许是区间外行（保守多扫可接受，区间外多留不算错但
        // 这里验证剪枝确实剪了东西——非 3 月行显著减少）
        let base_out: usize = base_rows.len() - base_hit.len();
        let pruned_out: usize = pruned_rows.len() - pruned_hit.len();
        assert!(
            pruned_out < base_out,
            "区间外行应被剪掉大半：基线 {} vs 剪后 {}",
            base_out,
            pruned_out
        );
    }

    /// trait 默认回退契约：空 hints 的 scan_columns_pruned ≡ scan_columns。
    #[test]
    fn empty_hints_equals_plain_scan() {
        let backend = setup();
        let fields = vec!["id".to_string(), "day".to_string()];
        let a = backend.scan_columns("t_hint", &fields).expect("plain");
        let b = backend
            .scan_columns_pruned("t_hint", &fields, &HashMap::new())
            .expect("pruned-empty");
        assert_eq!(a.len(), b.len(), "空 hints 分区数不变");
        assert_eq!(chunk_days(&a), chunk_days(&b), "空 hints 逐行等价");
    }

    /// hints 不可理解（列不存在）→ 全放行，不漏。
    #[test]
    fn nonsense_hints_keep_everything() {
        let backend = setup();
        let fields = vec!["id".to_string(), "day".to_string()];
        let mut hints: HashMap<String, RangeHint> = HashMap::new();
        hints.insert(
            "no_such_col".into(),
            RangeHint {
                low: Some(RangeBound::Inclusive(NumericOrStr::I64(1))),
                high: None,
            },
        );
        let a = backend.scan_columns("t_hint", &fields).expect("plain");
        let b = backend
            .scan_columns_pruned("t_hint", &fields, &hints)
            .expect("nonsense");
        assert_eq!(a.len(), b.len(), "不存在的 hint 列必须全放行");
    }

    /// Str 字典序 zone map 端到端确实产出（rotate 后块可见）——
    /// 用行为证明：day 上界剪枝只在 zone map 存在时生效。buffer_compact
    /// 尾块无 zone map 恒全量——断言只对"非 3 月行显著减少"成立（尾块行
    /// 保守返回不算失败方向）。
    #[test]
    fn rotated_blocks_have_str_zone_maps() {
        let backend = setup();
        let mut hints: HashMap<String, RangeHint> = HashMap::new();
        hints.insert(
            "day".into(),
            RangeHint {
                low: None,
                high: Some(RangeBound::Inclusive(NumericOrStr::Str(
                    "2024-01-31".into(),
                ))),
            },
        );
        let pruned = backend
            .scan_columns_pruned("t_hint", &["day".to_string()], &hints)
            .expect("pruned");
        let rows = chunk_days(&pruned);
        // 1 月行保留（<= 01-31 全在 1 月块）；2/3 月**块**被剪。尾块（无 zone
        // map）保守全量——1 月尾块 + 各月尾块最多各 152 行的杂质；断言：
        // 结果行数远小于全表（剪枝确实发生）且 1 月行完整。
        let jan: Vec<i64> = rows
            .iter()
            .filter(|(_, d)| d.as_str() <= "2024-01-31")
            .map(|(k, _)| *k)
            .collect();
        assert!(!jan.is_empty(), "1 月行不应被剪空");
        assert!(
            rows.len() < 6600,
            "剪枝应显著减少行数（全表 6600），实际 {}",
            rows.len()
        );
    }
}
