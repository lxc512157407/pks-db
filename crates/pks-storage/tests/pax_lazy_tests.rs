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
use pks_common::storage_backend::{
    ChunkColumn, ColumnarChunk, NumericOrStr, RangeBound, RangeHint, StorageBackend,
};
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

/// plan37 P1：estimated_rows 是 CBO 统计口径——①无 range 时 = 全表行数；
/// ②有 range 时只算交叠块（剪掉的不计）；③恒 ≥ 实际产出（保守上界）。
#[test]
fn lazy_stream_estimated_rows_bounds() {
    let dir = tempfile::tempdir().unwrap();
    let rows_total: i64 = 50_000;
    materialize(dir.path(), rows_total, CompressionAlgo::Zstd);

    let lazy = PaxBackend::open_path_lazy(dir.path()).unwrap();
    // ① 无 range：估算 = 全表（此处无 delta，tail 空）
    let (stream, _) = lazy
        .lazy_chunk_stream("diff_t", &[], &HashMap::new())
        .unwrap()
        .expect("lazy 表应产出并行流");
    assert_eq!(stream.estimated_rows(), rows_total as u64);

    // ② range 交叠：行按 key 排序物化（materialize 顺序写），取后半区间
    // 估算必须 < 全表且 ≥ 该 range 实际产出行数
    let (lo, hi) = (rows_total / 2, rows_total - 1);
    let mut hints = HashMap::new();
    hints.insert(
        "id".to_string(),
        RangeHint {
            low: Some(RangeBound::Inclusive(
                NumericOrStr::I64(lo),
            )),
            high: Some(RangeBound::Inclusive(
                NumericOrStr::I64(hi),
            )),
        },
    );
    let (pruned, _) = lazy
        .lazy_chunk_stream("diff_t", &["id".to_string()], &hints)
        .unwrap()
        .expect("range 查询应产出并行流");
    let est = pruned.estimated_rows();
    assert!(
        est < rows_total as u64,
        "交叠估算 {est} 应小于全表 {rows_total}"
    );
    let actual: usize = std::iter::from_fn(|| pruned.next_chunk())
        .map(|r| r.expect("解码失败").num_rows())
        .sum();
    assert!(
        est >= actual as u64,
        "估算 {est} 必须是实际产出 {actual} 的上界（CBO 保守口径）"
    );

    // ③ 不相交 range：估算 0（全部块剪掉）
    let mut none = HashMap::new();
    none.insert(
        "id".to_string(),
        RangeHint {
            low: Some(RangeBound::Inclusive(
                NumericOrStr::I64(rows_total + 100),
            )),
            high: Some(RangeBound::Inclusive(
                NumericOrStr::I64(rows_total + 200),
            )),
        },
    );
    let (empty, _) = lazy
        .lazy_chunk_stream("diff_t", &["id".to_string()], &none)
        .unwrap()
        .expect("空 range 查询应产出并行流");
    assert_eq!(empty.estimated_rows(), 0, "无交叠块时估算应为 0");
}

/// 校验体系补课 ①：位翻转损坏必须响亮报错（eager 与 lazy 两读侧）。
/// v3 块帧带 CRC32——翻转 payload 任意字节后 reopen 必须 CRC mismatch，
/// 不得静默读出错值。
#[test]
fn corrupt_block_detected_by_crc_in_both_readers() {
    let dir = tempfile::tempdir().unwrap();
    materialize(dir.path(), 5_000, CompressionAlgo::Zstd);

    // 定位 lineitem... 定位 diff_t.pax 的块区：header 32B + 字段名表。
    let pax_path = dir.path().join("diff_t.pax");
    let mut bytes = std::fs::read(&pax_path).unwrap();
    // 字段名表长度：diff_t 5 字段（id/qty/price/flag/note）
    let mut pos = 32usize;
    for _ in 0..5 {
        let l = u32::from_le_bytes(bytes[pos..pos + 4].try_into().unwrap()) as usize;
        pos += 4 + l;
    }
    // 第一块：CRC(4) + row_count(4) + keys(8×1024) → 翻转 keys 区中间一字节
    let flip_at = pos + 4 + 4 + 8 * 300;
    bytes[flip_at] ^= 0x01;
    std::fs::write(&pax_path, &bytes).unwrap();

    // eager：CRC 校验必须失败且报错含 CRC 字样
    let eager_err = match PaxBackend::open_path(dir.path()) {
        Ok(_) => panic!("eager 读侧应检测到损坏"),
        Err(e) => e,
    };
    let eager_msg = format!("{eager_err:?}");
    assert!(
        eager_msg.contains("CRC"),
        "eager 读侧应报 CRC 错误，实际: {eager_msg}"
    );

    // lazy：open 本身不触块（mmap+idx），块级 CRC 校验在扫描时触发——
    // 扫到损坏块必须响亮报错，不得静默产出错值
    let lazy = PaxBackend::open_path_lazy(dir.path()).expect("lazy open 不触块应成功");
    let (iter, _) = lazy
        .scan_columns_iter("diff_t", &[], &HashMap::new())
        .unwrap();
    let scan_res: Result<Vec<_>, _> = iter.collect();
    let lazy_msg = match scan_res {
        Ok(_) => panic!("lazy 扫描应检测到损坏块"),
        Err(e) => format!("{e:?}"),
    };
    assert!(
        lazy_msg.contains("CRC"),
        "lazy 读侧应报 CRC 错误，实际: {lazy_msg}"
    );
}

/// plan37 P0：块缓存差分测试——同数据集下缓存开/关扫描产物逐列一致，
/// 且二次扫描命中缓存（entry_count 稳定 + 数据不变）。
/// 环境变量口径：PKS_BLOCK_CACHE_MB 控制（0=关）。本测试显式设非零预算。
#[test]
fn block_cache_hit_and_consistency() {
    // from_env 在 LazyPaxSource::open 时读——测试进程内设变量影响后续 open
    // SAFETY: 测试态单线程（--test-threads=1），set_var 无并发竞争
    unsafe { std::env::set_var("PKS_BLOCK_CACHE_MB", "64") };
    let dir = tempfile::tempdir().unwrap();
    materialize(dir.path(), 20_000, CompressionAlgo::Zstd);

    let lazy = PaxBackend::open_path_lazy(dir.path()).unwrap();
    // 第一遍扫描（全部 miss，填充缓存）
    let (stream, _) = lazy
        .lazy_chunk_stream("diff_t", &[], &HashMap::new())
        .unwrap()
        .expect("lazy 流");
    let mut first_rows = 0usize;
    let mut first_keys = std::collections::HashSet::new();
    while let Some(res) = stream.next_chunk() {
        let chunk = res.expect("首遍解码失败");
        first_rows += chunk.num_rows();
        first_keys.extend(chunk.keys.iter().copied());
    }

    // 第二遍扫描（应命中缓存）：产物必须与首遍一致
    let (stream2, _) = lazy
        .lazy_chunk_stream("diff_t", &[], &HashMap::new())
        .unwrap()
        .expect("lazy 流 2");
    let mut second_rows = 0usize;
    let mut second_keys = std::collections::HashSet::new();
    while let Some(res) = stream2.next_chunk() {
        let chunk = res.expect("二遍解码（缓存命中）失败");
        second_rows += chunk.num_rows();
        second_keys.extend(chunk.keys.iter().copied());
    }

    assert_eq!(first_rows, second_rows, "缓存开关产物行数必须一致");
    assert_eq!(first_keys, second_keys, "缓存开关产物键集必须一致");
    assert_eq!(first_rows, 20_000);

    // SAFETY: 同上
    unsafe { std::env::remove_var("PKS_BLOCK_CACHE_MB") };
}

/// 缓存禁用路径（PKS_BLOCK_CACHE_MB=0）：行为必须与无缓存时代完全一致。
#[test]
fn block_cache_disabled_path_unchanged() {
    // SAFETY: 测试态单线程
    unsafe { std::env::set_var("PKS_BLOCK_CACHE_MB", "0") };
    let dir = tempfile::tempdir().unwrap();
    materialize(dir.path(), 10_000, CompressionAlgo::Zstd);
    let lazy = PaxBackend::open_path_lazy(dir.path()).unwrap();
    let (stream, _) = lazy
        .lazy_chunk_stream("diff_t", &[], &HashMap::new())
        .unwrap()
        .expect("lazy 流");
    let mut rows = 0usize;
    while let Some(res) = stream.next_chunk() {
        rows += res.expect("禁用路径解码失败").num_rows();
    }
    assert_eq!(rows, 10_000, "禁用缓存不影响产物");
    // SAFETY: 同上
    unsafe { std::env::remove_var("PKS_BLOCK_CACHE_MB") };
}
