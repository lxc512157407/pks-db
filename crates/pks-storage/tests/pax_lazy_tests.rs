//! plan36 S2 验收门：eager-vs-lazy 差分测试。
//!
//! 同一 .pax 文件两路解码逐列比对：
//! - eager：`open_path`（load_table_from_file 全量驻留）→ `scan_columns`
//! - lazy：`open_path_lazy`（mmap + idx 按需解压）→ `scan_columns_iter`
//!
//! 两套加载路径任何分支不一致 = 查询结果不一致——本测试为 S2 验收门
//! （计划原文）。测试覆盖：全列投影 / 子集投影（含表外列）/ null 语义 /
//! 多算法（Zstd/LZ4/None）/ 行数与键序。

use pks_common::entity::{EntityDef, FieldDef, FieldType};
use pks_common::storage_backend::{ChunkColumn, ColumnarChunk, StorageBackend};
use pks_common::value::CompactValue;
use pks_storage::pax_backend::PaxBackend;
use pks_storage::pax_backend::utils::pax_stream::PaxStreamTableWriter;
use pks_storage::pax_backend::utils::CompressionAlgo;
use std::collections::HashMap;
use std::io::Write;

type JsonValue = serde_json::Value;

fn diff_entity() -> EntityDef {
    let f = |name: &str, ft: FieldType| FieldDef {
        name: name.to_string(),
        field_type: ft,
        primary_key: false,
        ..Default::default()
    };
    EntityDef {
        table_name: "diff_t".into(),
        fields: vec![
            FieldDef {
                name: "id".into(),
                field_type: FieldType::I64,
                primary_key: true,
                ..Default::default()
            },
            f("qty", FieldType::I64),
            f("price", FieldType::F64),
            f("flag", FieldType::Bool),
            f("note", FieldType::String),
        ],
        ..Default::default()
    }
}

/// 行生成（i 决定 null 语义：i%5==0 的 note 为 null）
fn row_json(i: i64) -> JsonValue {
    let note = if i % 5 == 0 {
        serde_json::json!(null)
    } else {
        serde_json::json!(format!("note_{:04}", i % 137))
    };
    serde_json::json!({
        "id": i,
        "qty": i * 3 - 7,
        "price": (i as f64) * 1.25,
        "flag": i % 2 == 0,
        "note": note,
    })
}

/// 落盘一个差分测试库：schema（schemas/*.json）+ 数据（diff_t.pax + .pax.idx）
fn materialize(dir: &std::path::Path, rows: i64, algo: CompressionAlgo) {
    let entity = diff_entity();
    let schemas = dir.join("schemas");
    std::fs::create_dir_all(&schemas).unwrap();
    let json = serde_json::to_string(&entity).unwrap();
    std::fs::write(schemas.join("diff_t.json"), json).unwrap();

    let path = dir.join("diff_t.pax");
    let mut w =
        PaxStreamTableWriter::create(&path, &entity, rows as u64, algo, true).unwrap();
    for i in 0..rows {
        w.push_row(i, row_json(i)).unwrap();
    }
    w.finish().unwrap();
}

/// 逐 chunk 逐列比对（值级断言，不是指针相等）
fn assert_chunk_equal(a: &ColumnarChunk, b: &ColumnarChunk, ctx: &str) {
    assert_eq!(a.keys, b.keys, "{ctx}: keys 不一致");
    assert_eq!(a.field_names, b.field_names, "{ctx}: field_names 不一致");
    assert_eq!(a.columns.len(), b.columns.len(), "{ctx}: 列数不一致");
    for (ci, (ca, cb)) in a.columns.iter().zip(b.columns.iter()).enumerate() {
        assert_eq!(chunk_col_str(ca), chunk_col_str(cb), "{ctx}: 列 {ci} 不一致");
    }
}

/// ChunkColumn → 字符串向量（null 语义敏感的比对载体）
fn chunk_col_str(c: &ChunkColumn) -> Vec<String> {
    match c {
        ChunkColumn::Compact(v) => v
            .iter()
            .map(|cv| match cv {
                CompactValue::Null => "NULL".to_string(),
                CompactValue::I64(x) => format!("I:{x}"),
                CompactValue::F64(x) => format!("F:{x}"),
                CompactValue::Bool(x) => format!("B:{x}"),
                CompactValue::SmallStr(s) => format!("S:{}", s.to_string()),
                CompactValue::String(s) => format!("S:{s}"),
                other => format!("O:{other:?}"),
            })
            .collect(),
        ChunkColumn::I64 { values, nulls } => values
            .iter()
            .zip(nulls)
            .map(|(v, n)| if *n { "NULL".into() } else { format!("I:{v}") })
            .collect(),
        ChunkColumn::F64 { values, nulls } => values
            .iter()
            .zip(nulls)
            .map(|(v, n)| if *n { "NULL".into() } else { format!("F:{v}") })
            .collect(),
        ChunkColumn::Bool { values, nulls } => values
            .iter()
            .zip(nulls)
            .map(|(v, n)| if *n { "NULL".into() } else { format!("B:{v}") })
            .collect(),
        ChunkColumn::VarStr {
            bytes,
            offsets,
            nulls,
        } => offsets
            .windows(2)
            .zip(nulls.iter())
            .map(|(w, n)| {
                if *n {
                    "NULL".to_string()
                } else {
                    format!("S:{}", String::from_utf8_lossy(&bytes[w[0] as usize..w[1] as usize]))
                }
            })
            .collect(),
        // U64/Decimal128：本测试 schema 不产生，出现即显式报错（防静默漏比）
        ChunkColumn::U64 { .. } => vec!["ERR:U64-UNEXPECTED".into()],
        ChunkColumn::Decimal128 { .. } => vec!["ERR:DEC-UNEXPECTED".into()],
        // plan32 G2 共享快路径（eager 干净块产出）：与 owned 变体值语义逐一
        // 相同，这里展开为同款字符串比对——共享 vs gather 的等价性正是差分
        // 测试要锁定的对象。
        ChunkColumn::SharedI64 { values, nulls } => values
            .iter()
            .zip(nulls.iter())
            .map(|(v, n)| if *n { "NULL".into() } else { format!("I:{v}") })
            .collect(),
        ChunkColumn::SharedF64 { values, nulls } => values
            .iter()
            .zip(nulls.iter())
            .map(|(v, n)| if *n { "NULL".into() } else { format!("F:{v}") })
            .collect(),
        ChunkColumn::SharedBool { values, nulls } => values
            .iter()
            .zip(nulls.iter())
            .map(|(v, n)| if *n { "NULL".into() } else { format!("B:{v}") })
            .collect(),
        ChunkColumn::SharedVarStr { buf, nulls } => {
            let n = nulls.len();
            (0..n)
                .map(|i| {
                    if nulls[i] {
                        "NULL".to_string()
                    } else {
                        let s: &[u8] = buf.get(i).unwrap_or(&[]);
                        format!("S:{}", String::from_utf8_lossy(s))
                    }
                })
                .collect()
        }
        ChunkColumn::SharedDecimal128 { .. } => vec!["ERR:DEC-UNEXPECTED".into()],
    }
}

fn run_diff(fields: &[String], rows: i64, algo: CompressionAlgo) {
    let dir = tempfile::tempdir().unwrap();
    materialize(dir.path(), rows, algo);

    // eager 路
    let eager = PaxBackend::open_path(dir.path()).unwrap();
    let eager_chunks = eager.scan_columns("diff_t", fields).unwrap();

    // lazy 路
    let lazy = PaxBackend::open_path_lazy(dir.path()).unwrap();
    assert!(lazy.has_lazy_scan("diff_t"), "lazy 打开后表应标记流式");
    let (iter, partitions) = lazy.scan_columns_iter("diff_t", fields, &HashMap::new()).unwrap();
    let lazy_chunks: Vec<ColumnarChunk> = iter.collect::<Result<_, _>>().unwrap();

    // 差分：chunk 数、行总数、逐列值
    let eager_rows: usize = eager_chunks.iter().map(|c| c.num_rows()).sum();
    let lazy_rows: usize = lazy_chunks.iter().map(|c| c.num_rows()).sum();
    assert_eq!(eager_rows, lazy_rows, "行总数不一致（{} 行档）", rows);
    assert_eq!(eager_rows, rows as usize, "行数应等于写入数");
    assert!(partitions >= lazy_chunks.len(), "分区数应 ≥ 实际产出 chunk 数");
    assert_eq!(
        eager_chunks.len(),
        lazy_chunks.len(),
        "chunk 数不一致（块序对齐）"
    );
    for (i, (a, b)) in eager_chunks.iter().zip(lazy_chunks.iter()).enumerate() {
        assert_chunk_equal(a, b, &format!("chunk #{i}"));
    }

    // 行值抽查：null 语义由值级比对已覆盖（chunk_col_str 区分 NULL 与空串）
    let _ = std::io::stdout().flush();
}

#[test]
fn lazy_diff_full_projection_zstd() {
    run_diff(&[], 3000, CompressionAlgo::Zstd);
}

#[test]
fn lazy_diff_subset_projection_lz4() {
    let fields: Vec<String> = ["qty", "note", "id"]
        .iter()
        .map(|s| s.to_string())
        .collect();
    run_diff(&fields, 2500, CompressionAlgo::Lz4);
}

#[test]
fn lazy_diff_missing_column_nulls() {
    // 投影含表外列 → 全 Null 列（与 eager 语义一致）
    let fields: Vec<String> = ["id", "ghost_col"].iter().map(|s| s.to_string()).collect();
    run_diff(&fields, 1024, CompressionAlgo::None);
}

#[test]
fn lazy_diff_exact_block_boundary() {
    // 恰好 2 个满块（无尾块）——边界档
    run_diff(&[], 2048, CompressionAlgo::Zstd);
}

#[test]
fn lazy_open_falls_back_when_idx_missing() {
    // 删掉 idx → open_path_lazy 降级 eager（不报错），行为与 open_path 一致
    let dir = tempfile::tempdir().unwrap();
    materialize(dir.path(), 512, CompressionAlgo::Zstd);
    std::fs::remove_file(dir.path().join("diff_t.pax.idx")).unwrap();

    let lazy = PaxBackend::open_path_lazy(dir.path()).unwrap();
    assert!(!lazy.has_lazy_scan("diff_t"), "idx 缺失应降级 eager");
    let chunks = lazy.scan_columns("diff_t", &[]).unwrap();
    let rows: usize = chunks.iter().map(|c| c.num_rows()).sum();
    assert_eq!(rows, 512);
}

#[test]
fn lazy_count_is_o1_from_idx() {
    let dir = tempfile::tempdir().unwrap();
    materialize(dir.path(), 1500, CompressionAlgo::Zstd);
    let lazy = PaxBackend::open_path_lazy(dir.path()).unwrap();
    assert_eq!(lazy.count("diff_t").unwrap(), 1500);
}

/// WAL replay 落 delta 层的行必须在 lazy 扫描中可见（覆盖语义）。
/// 构造：物化 100 行 → 关库 → eager 开库写一行（进 WAL）→ lazy 开库 →
/// 全表扫描应含 101 行（stable 100 + delta 新 key=100）。
#[test]
fn lazy_scan_merges_wal_delta() {
    let dir = tempfile::tempdir().unwrap();
    materialize(dir.path(), 100, CompressionAlgo::Zstd);

    // eager 开库 → 插入一行新 key（进 WAL）→ 关库（数据在 WAL，未 checkpoint）
    {
        let db = PaxBackend::open_path(dir.path()).unwrap();
        let mut vals = HashMap::new();
        vals.insert("qty".to_string(), serde_json::json!(999));
        vals.insert("note".to_string(), serde_json::json!("wal_row"));
        db.insert("diff_t", 100, vals).unwrap(); // key=100：stable 无此键
        db.flush().unwrap();
    }

    // lazy 开库：WAL replay 落 delta 层，全表扫描应见 101 行
    let lazy = PaxBackend::open_path_lazy(dir.path()).unwrap();
    let (iter, _) = lazy
        .scan_columns_iter("diff_t", &["qty".to_string()].as_slice(), &HashMap::new())
        .unwrap();
    let chunks: Vec<ColumnarChunk> = iter.collect::<Result<_, _>>().unwrap();
    let rows: usize = chunks.iter().map(|c| c.num_rows()).sum();
    assert_eq!(rows, 101, "delta 行（key=100）必须出现在 lazy 扫描中");
    // 新行值可见（qty=999）
    let qty_vals: Vec<String> = chunks
        .iter()
        .flat_map(|c| c.columns.iter().flat_map(chunk_col_str))
        .collect();
    assert!(
        qty_vals.iter().any(|v| v == "I:999"),
        "delta 行 qty=999 应可见"
    );
}

/// plan37：无锁并行流的游标正确性——4 线程争抢 next_chunk，行数/键集
/// 不重不漏（与串行迭代器同语义，只是消费方并行）。
#[test]
fn lazy_parallel_stream_no_dup_no_miss() {
    let dir = tempfile::tempdir().unwrap();
    let rows_total: i64 = 50_000;
    materialize(dir.path(), rows_total, CompressionAlgo::Zstd);

    let lazy = PaxBackend::open_path_lazy(dir.path()).unwrap();
    let (stream, partitions) = lazy
        .lazy_chunk_stream("diff_t", &[], &HashMap::new())
        .unwrap()
        .expect("lazy 表应产出并行流");

    let seen = std::sync::Mutex::new(std::collections::HashSet::<i64>::new());
    let row_sum = std::sync::atomic::AtomicUsize::new(0);
    std::thread::scope(|s| {
        for _ in 0..4 {
            let stream = &stream;
            let seen = &seen;
            let row_sum = &row_sum;
            s.spawn(move || {
                while let Some(res) = stream.next_chunk() {
                    let chunk = res.expect("并行解码失败");
                    row_sum.fetch_add(chunk.num_rows(), std::sync::atomic::Ordering::Relaxed);
                    let mut g = seen.lock().unwrap();
                    for k in &chunk.keys {
                        assert!(g.insert(*k), "键 {k} 被重复产出");
                    }
                }
            });
        }
    });

    assert_eq!(
        row_sum.load(std::sync::atomic::Ordering::Relaxed),
        rows_total as usize,
        "行数应无遗漏"
    );
    assert_eq!(
        seen.lock().unwrap().len(),
        rows_total as usize,
        "键集应无重复无遗漏"
    );
    assert!(partitions >= 1);
}
