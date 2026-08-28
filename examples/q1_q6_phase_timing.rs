//! plan37 ①：SF=50 真实数据集单遍扫描分相计时——Q1/Q6 的 ~11s 地板拆账。
//!
//! 三相位分别计时（对 benches/tpch_data/50/lineitem.pax 直读）：
//! 1. **解压**：LazyPaxSource::read_block（mmap → zstd 解压 → PaxBlock）
//! 2. **列解码**：lazy_block_chunk（PaxBlock → ColumnarChunk，含 gather/转换器）
//! 3. **Arrow 转换**：columnar_chunk_into_record_batch（Chunk → RecordBatch）
//!
//! 对照 Q1（7 列投影）与 Q6（4 列投影 + 日期过滤），每相跑 2 遍取第二遍
//! （第一遍暖 OS 页缓存 + 块缓存，第二遍是稳态）。PKS_BLOCK_CACHE_MB=0
//! 强制关缓存（分相要的就是裸解压成本）。
//!
//! 运行：cargo run --release --features manual-bench,datafusion-integration --example q1_q6_phase_timing
//! （需先有 benches/tpch_data/50 数据集——nightly_plan36 SF=50 物化产物）

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Instant;

use pks_db::entity::{EntityDef, FieldDef, FieldType};
use pks_db::storage::pax_backend::utils::pax_lazy::LazyPaxSource;

fn lineitem_entity() -> EntityDef {
    // 与 benches/tpch_bench.rs 同 schema（列集取 Q1 需要的超集）
    EntityDef {
        table_name: "lineitem".into(),
        fields: vec![
            FieldDef { name: "l_pk".into(), field_type: FieldType::I64, primary_key: true, nullable: false, ..Default::default() },
            FieldDef { name: "l_orderkey".into(), field_type: FieldType::I64, nullable: false, ..Default::default() },
            FieldDef { name: "l_partkey".into(), field_type: FieldType::I64, ..Default::default() },
            FieldDef { name: "l_suppkey".into(), field_type: FieldType::I64, ..Default::default() },
            FieldDef { name: "l_linenumber".into(), field_type: FieldType::I64, ..Default::default() },
            FieldDef { name: "l_quantity".into(), field_type: FieldType::I64, ..Default::default() },
            FieldDef { name: "l_extendedprice".into(), field_type: FieldType::Decimal { precision: 15, scale: 2 }, ..Default::default() },
            FieldDef { name: "l_discount".into(), field_type: FieldType::Decimal { precision: 15, scale: 2 }, ..Default::default() },
            FieldDef { name: "l_tax".into(), field_type: FieldType::Decimal { precision: 15, scale: 2 }, ..Default::default() },
            FieldDef { name: "l_returnflag".into(), field_type: FieldType::String, ..Default::default() },
            FieldDef { name: "l_linestatus".into(), field_type: FieldType::String, ..Default::default() },
            FieldDef { name: "l_shipdate".into(), field_type: FieldType::String, ..Default::default() },
            FieldDef { name: "l_commitdate".into(), field_type: FieldType::String, ..Default::default() },
            FieldDef { name: "l_receiptdate".into(), field_type: FieldType::String, ..Default::default() },
            FieldDef { name: "l_shipinstruct".into(), field_type: FieldType::String, ..Default::default() },
            FieldDef { name: "l_shipmode".into(), field_type: FieldType::String, ..Default::default() },
            FieldDef { name: "l_comment".into(), field_type: FieldType::String, ..Default::default() },
        ],
        ..Default::default()
    }
}

struct PhaseTimes {
    decompress_ms: f64,
    chunk_ms: f64,
    arrow_ms: f64,
    rows: usize,
    blocks: usize,
}

fn phase_run(
    src: &LazyPaxSource,
    entity: &EntityDef,
    fields: &[String],
    projected: Option<&[usize]>,
) -> PhaseTimes {
    let mut t_decomp = 0.0f64;
    let mut t_chunk = 0.0f64;
    let mut t_arrow = 0.0f64;
    let mut rows = 0usize;
    let n = src.num_blocks();

    for i in 0..n {
        // 相 1：解压（read_block_projected 内含 mmap 读 + 解压 + CRC 校验；
        // projected = Some 时只解投影列——④a 投影懒解压口径）
        let t0 = Instant::now();
        let block = src
            .read_block_projected(i, None, projected)
            .expect("read_block")
            .expect("block");
        t_decomp += t0.elapsed().as_secs_f64() * 1000.0;

        // 相 2：PaxBlock → ColumnarChunk（typed gather + 转换器 + delta 排除）
        let t1 = Instant::now();
        let empty = std::collections::HashSet::new();
        let chunk = pks_db::storage::pax_backend::pax_table_scan::lazy_block_chunk(
            &block, entity, fields, &empty,
        );        rows += chunk.num_rows();
        t_chunk += t1.elapsed().as_secs_f64() * 1000.0;

        // 相 3：ColumnarChunk → RecordBatch（Arrow 构建）
        let t2 = Instant::now();
        let field_defs: Vec<FieldDef> = fields
            .iter()
            .map(|n| entity.fields.iter().find(|f| &f.name == n).unwrap().clone())
            .collect();
        let schema = pks_db::datafusion::arrow_conv::fields_to_schema(&field_defs);
        let batch = pks_db::datafusion::arrow_conv::columnar_chunk_into_record_batch(
            chunk, &field_defs, schema,
        )
        .expect("arrow conv");
        std::hint::black_box(&batch);
        t_arrow += t2.elapsed().as_secs_f64() * 1000.0;
    }

    PhaseTimes {
        decompress_ms: t_decomp,
        chunk_ms: t_chunk,
        arrow_ms: t_arrow,
        rows,
        blocks: n,
    }
}

fn report(name: &str, p: &PhaseTimes) {
    let total = p.decompress_ms + p.chunk_ms + p.arrow_ms;
    println!(
        "{name:<28} 块={:<6} 行={:<9} 总={:>8.0}ms | 解压={:>8.0}ms ({:>4.1}%) 列转换={:>8.0}ms ({:>4.1}%) Arrow={:>8.0}ms ({:>4.1}%)",
        p.blocks,
        p.rows,
        total,
        p.decompress_ms,
        p.decompress_ms / total * 100.0,
        p.chunk_ms,
        p.chunk_ms / total * 100.0,
        p.arrow_ms,
        p.arrow_ms / total * 100.0,
    );
}

fn main() {
    // SAFETY: main 首行，单线程启动期无并发
    unsafe { std::env::set_var("PKS_BLOCK_CACHE_MB", "0") };

    // 路径可参数化：默认 v2 老格式数据集；可传 v4 转码产物对比
    let pax_path = std::env::args()
        .nth(1)
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| std::path::PathBuf::from("benches/tpch_data/50/lineitem.pax"));
    if !pax_path.exists() {
        eprintln!("数据集不存在：{}（先跑 nightly_plan36 SF=50 物化）", pax_path.display());
        std::process::exit(1);
    }

    let entity = lineitem_entity();
    let src = Arc::new(
        LazyPaxSource::open(&pax_path, &entity).expect("lazy open"),
    );
    println!(
        "=== Q1/Q6 单遍扫描分相计时（lineitem.pax，{} 块，{} 行）===",
        src.num_blocks(),
        src.total_rows()
    );
    println!("{:-<100}", "");

    // Q1 列集（GROUP BY 2 + 聚合 5）
    let q1_fields: Vec<String> = [
        "l_returnflag", "l_linestatus", "l_quantity", "l_extendedprice",
        "l_discount", "l_tax",
    ]
    .iter()
    .map(|s| s.to_string())
    .collect();

    // Q6 列集（过滤 3 + 聚合 3，无 GROUP BY）
    let q6_fields: Vec<String> = [
        "l_shipdate", "l_quantity", "l_extendedprice", "l_discount",
    ]
    .iter()
    .map(|s| s.to_string())
    .collect();

    // 全列对照（解压是全列口径，转换/Arrow 才随投影缩）
    let all_fields: Vec<String> =
        entity.fields.iter().map(|f| f.name.clone()).collect();

    // 投影列索引：实体字段序（与 LazyChunkStream::projected_cols 同口径）
    let proj_idx = |fields: &[String]| -> Vec<usize> {
        fields
            .iter()
            .filter_map(|f| entity.fields.iter().position(|ef| &ef.name == f))
            .collect()
    };

    // 每组跑 2 遍取第 2 遍（第 1 遍暖 OS 页缓存）。
    // 每组两个口径：全列解压（旧路径）vs 投影懒解压（④a，只解投影列）。
    for (name, fields) in [
        ("Q1 投影 (6 列)", &q1_fields),
        ("Q6 投影 (4 列)", &q6_fields),
        ("全列 (17 列)", &all_fields),
    ] {
        let _warm = phase_run(&src, &entity, fields, None);
        let p = phase_run(&src, &entity, fields, None);
        report(&format!("{name} [全列解压]"), &p);
        let idx = proj_idx(fields);
        let _warm = phase_run(&src, &entity, fields, Some(&idx));
        let p = phase_run(&src, &entity, fields, Some(&idx));
        report(&format!("{name} [投影解压]"), &p);
    }

    println!("{:-<100}", "");
    println!("判读：解压占比高 → Zstd→LZ4/解压并行化；列转换高 → gather 零拷贝；Arrow 高 → builder 复用。");
}
