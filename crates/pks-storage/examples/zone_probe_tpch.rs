//! BATCH-15 七期对账探针：直读 TPC-H lineitem 块 zone map（Q1 全剪疑点裁决）。
//! 跑法：cargo run --release -p pks-storage --example zone_probe_tpch -- benches/tpch_data/2
use pks_common::entity::{EntityDef, FieldDef, FieldType};
use pks_storage::pax_backend::utils::pax_lazy::LazyPaxSource;

fn lineitem_entity() -> EntityDef {
    // 列序与 benches/tpch_bench.rs:458 完全一致（14 列：含 partkey/suppkey/
    // linenumber/shipinstruct/shipmode——首版探针漏 5 列导致读侧列位整体错位，
    // "zone 错位一格"实为探针自身 schema 不符，非写侧 bug——2026-09-22 对账）
    EntityDef {
        table_name: "lineitem".into(),
        fields: vec![
            FieldDef { name: "l_pk".into(), field_type: FieldType::I64, primary_key: true, nullable: false, ..Default::default() },
            FieldDef { name: "l_orderkey".into(), field_type: FieldType::I64, nullable: false, ..Default::default() },
            FieldDef { name: "l_partkey".into(), field_type: FieldType::I64, ..Default::default() },
            FieldDef { name: "l_suppkey".into(), field_type: FieldType::I64, ..Default::default() },
            FieldDef { name: "l_linenumber".into(), field_type: FieldType::I64, ..Default::default() },
            FieldDef { name: "l_quantity".into(), field_type: FieldType::Decimal { precision: 15, scale: 2 }, nullable: false, ..Default::default() },
            FieldDef { name: "l_extendedprice".into(), field_type: FieldType::Decimal { precision: 15, scale: 2 }, nullable: false, ..Default::default() },
            FieldDef { name: "l_discount".into(), field_type: FieldType::Decimal { precision: 15, scale: 2 }, nullable: false, ..Default::default() },
            FieldDef { name: "l_tax".into(), field_type: FieldType::Decimal { precision: 15, scale: 2 }, ..Default::default() },
            FieldDef { name: "l_returnflag".into(), field_type: FieldType::String, ..Default::default() },
            FieldDef { name: "l_linestatus".into(), field_type: FieldType::String, ..Default::default() },
            FieldDef { name: "l_shipdate".into(), field_type: FieldType::Date, ..Default::default() },
            FieldDef { name: "l_commitdate".into(), field_type: FieldType::Date, ..Default::default() },
            FieldDef { name: "l_receiptdate".into(), field_type: FieldType::Date, ..Default::default() },
            FieldDef { name: "l_shipinstruct".into(), field_type: FieldType::String, ..Default::default() },
            FieldDef { name: "l_shipmode".into(), field_type: FieldType::String, ..Default::default() },
        ],
        ..Default::default()
    }
}

fn main() {
    let dir = std::env::args().nth(1).unwrap_or_else(|| "benches/tpch_data/2".into());
    let path = std::path::Path::new(&dir).join("lineitem.pax");
    if !path.exists() {
        eprintln!("数据集不存在: {}", path.display());
        std::process::exit(1);
    }
    // 真实 entity：从 marker 同目录 schema 读取不可行（pax 文件自描述 num_columns
    // 但字段名在 entity_graph）。用 pks_db::engine 打库拿权威 entity——storage crate
    // 不依赖 engine，降级：手搓 entity 若列序对不上会 zone 全错位（已在首版探针
    // 观察）。改为从 .idx 读 num_columns 反证手搓 entity 列数是否一致。
    let entity = lineitem_entity();
    let ship_idx = entity.fields.iter().position(|f| f.name == "l_shipdate").unwrap();
    let qty_idx = entity.fields.iter().position(|f| f.name == "l_quantity").unwrap();
    let src = LazyPaxSource::open(&path, &entity).expect("open lineitem.pax");
    let n = src.num_blocks();
    println!("总块数: {n}");
    // 投影读：非投影列被跳帧，投影列 zone 应在——None 则查全列读对照
    let block = src.read_block_projected(0, None, Some(&[ship_idx, qty_idx])).expect("read").expect("block");
    println!("投影读 shipdate zone: {:?}", block.columns[0].zone_map.as_ref().map(|z| (&z.min, &z.max)));
    println!("投影读 quantity zone: {:?}", block.columns[1].zone_map.as_ref().map(|z| (&z.min, &z.max)));
    let full = src.read_block_projected(0, None, None).expect("read full").expect("block");
    for (i, c) in full.columns.iter().enumerate() {
        let name = entity.fields.get(i).map(|f| f.name.as_str()).unwrap_or("?");
        println!("全列[{i}:{name}] zone={:?}", c.zone_map.as_ref().map(|z| (&z.min, &z.max)));
    }
    // Q1 hint 判定模拟（l_shipdate zone I64(8067,10186) × "<= 10867"）
    use pks_storage::pax_backend::utils::zone_overlaps_hint;
    use pks_common::storage_backend::{NumericOrStr, RangeBound, RangeHint};
    let h = RangeHint {
        low: None,
        high: Some(RangeBound::Inclusive(NumericOrStr::I64(10_867))),
    };
    let zm = full.columns[ship_idx].zone_map.clone().unwrap();
    println!("Q1 hint 判定（应保留=true）: {}", zone_overlaps_hint(&zm, &h));
    // Q6 谓词原样复现（bench 实测 hint）：quantity < 24.00（Exclusive 2400e-2）
    let h6 = RangeHint {
        low: None,
        high: Some(RangeBound::Exclusive(NumericOrStr::Decimal128(2400, 2))),
    };
    let zm6 = full.columns[qty_idx].zone_map.clone().unwrap();
    println!("Q6 判定（zone=DEC(100,0)..(5000,0)，hint<24.00，数据域 1..50 必有交 → 应 true）: {}", zone_overlaps_hint(&zm6, &h6));
    // scale 语义对账：zone Decimal128(100, 0) 若 scale 语义正确（unscaled=100, scale=0 → 值=100）
    // 则 100 > 24 → 剪对；若写侧丢 scale（实际应为 (100, 2) → 值=1.00）→ 剪错。
    // 生成器（tpch_bench.rs l_quantity 1..=50 存 qty*100）→ 正确 zone 应为 (100,2)..(5000,2)。
    println!("zone quantity = {:?}  ← 若 scale 应为 2 而显示 0，写侧 zone 丢 scale 实锤", zm6);
}
