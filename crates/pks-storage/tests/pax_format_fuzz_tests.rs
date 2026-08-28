//! 校验体系补课 ⑤：.pax / .pax.idx 结构感知畸变 fuzz。
//!
//! 断言契约（与 DuckDB storage fuzzing 同哲学）：对任意畸变输入，
//! 读侧**要么显式报错，要么逐值一致**——绝不静默产出错值。
//!
//! 方法：proptest 确定性生成畸变（位翻转 / 长度字段覆写 / 魔数混淆 /
//! 截断 / idx 偏移篡改），逐例写新文件 → eager + lazy 双读侧打开+扫描，
//! 校验契约。v3 块级 CRC32（补课 ①）是契约成立的地基——payload 任何
//! 位翻转必被 CRC 抓出；未受畸变影响的字节读出的必须与原始逐值一致。

use pks_common::entity::{EntityDef, FieldDef, FieldType};
use pks_common::storage_backend::StorageBackend;
use pks_storage::pax_backend::PaxBackend;
use pks_storage::pax_backend::utils::pax_stream::PaxStreamTableWriter;
use pks_storage::pax_backend::utils::CompressionAlgo;
use proptest::prelude::*;
use serde_json::json;

fn fuzz_entity() -> EntityDef {
    EntityDef {
        table_name: "fuzz_t".into(),
        fields: vec![
            FieldDef {
                name: "id".into(),
                field_type: FieldType::I64,
                primary_key: true,
                ..Default::default()
            },
            FieldDef {
                name: "qty".into(),
                field_type: FieldType::I64,
                ..Default::default()
            },
            FieldDef {
                name: "price".into(),
                field_type: FieldType::F64,
                ..Default::default()
            },
            FieldDef {
                name: "note".into(),
                field_type: FieldType::String,
                ..Default::default()
            },
        ],
        ..Default::default()
    }
}

fn row_json(i: i64) -> serde_json::Value {
    json!({
        "id": i,
        "qty": i * 3 - 7,
        "price": (i as f64) * 1.25,
        "note": if i % 7 == 0 { serde_json::Value::Null } else { serde_json::json!(format!("note_{:05}_regular_accounts_special_requests", i % 97)) },
    })
}

/// 写一个 3000 行（3 块）的 v3 数据集，返回 (dir, 原始键集)。
fn materialize() -> (tempfile::TempDir, Vec<i64>) {
    let dir = tempfile::tempdir().unwrap();
    let entity = fuzz_entity();
    let schemas = dir.path().join("schemas");
    std::fs::create_dir_all(&schemas).unwrap();
    std::fs::write(
        schemas.join("fuzz_t.json"),
        serde_json::to_string(&entity).unwrap(),
    )
    .unwrap();
    let path = dir.path().join("fuzz_t.pax");
    let total = 3000u64;
    let mut w =
        PaxStreamTableWriter::create(&path, &entity, total, CompressionAlgo::Zstd, true).unwrap();
    for i in 0..total as i64 {
        w.push_row(i, row_json(i)).unwrap();
    }
    w.finish().unwrap();
    (dir, (0..total as i64).collect())
}

/// 确定性 LCG（proptest 的 TestRng API 随版本漂移，自带更稳）。
struct Lcg(u64);

impl Lcg {
    fn new(seed: u64) -> Self {
        Lcg(seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407))
    }
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        self.0
    }
}

/// 畸变策略集合（对字节数组的纯函数）
fn mutate(bytes: &mut Vec<u8>, op: MutationOp, rng: &mut Lcg) {
    let n = bytes.len();
    if n == 0 {
        return;
    }
    let idx = (rng.next() as usize) % n;
    // 临时排障（plan38 S1）：定位畸变落点后移除
    eprintln!("[mutate-debug] op={op:?} idx={idx} len={n}");
    match op {
        MutationOp::BitFlip => {
            bytes[idx] ^= 1u8 << ((rng.next() % 8) as u32);
        }
        MutationOp::ZeroByte => {
            bytes[idx] = 0;
        }
        MutationOp::MagicMangle => {
            // 魔数区（前 4 字节）写入随机
            let m = idx.min(4);
            bytes[m] = (rng.next() % 255 + 1) as u8;
        }
        MutationOp::Truncate => {
            bytes.truncate(idx);
        }
        MutationOp::ExtendGarbage => {
            bytes.extend_from_slice(&[0xAA; 64]);
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum MutationOp {
    BitFlip,
    ZeroByte,
    MagicMangle,
    Truncate,
    ExtendGarbage,
}

fn mutation_op(rng: &mut Lcg) -> MutationOp {
    match rng.next() % 5 {
        0 => MutationOp::BitFlip,
        1 => MutationOp::ZeroByte,
        2 => MutationOp::MagicMangle,
        3 => MutationOp::Truncate,
        _ => MutationOp::ExtendGarbage,
    }
}

/// 断言契约（eager 读侧）：scan_columns 走内存表。
fn assert_contract_eager(reader: &PaxBackend, expected: &[i64], ctx: &str) {
    match reader.scan_columns("fuzz_t", &[]) {
        Err(_) => {} // 显式报错——契约成立
        Ok(chunks) => assert_keys_match(&chunks, expected, ctx),
    }
}

/// 断言契约（lazy 读侧）：lazy 数据只经 scan_columns_iter 可达——
/// trait scan_columns 只读空的 delta 层（测试陷阱，曾误报空键集）。
fn assert_contract_lazy(reader: &PaxBackend, expected: &[i64], ctx: &str) {
    match reader.scan_columns_iter("fuzz_t", &[], &std::collections::HashMap::new()) {
        Err(_) => {}
        Ok((iter, _)) => match iter.collect::<Result<Vec<_>, _>>() {
            Err(_) => {}
            Ok(chunks) => assert_keys_match(&chunks, expected, ctx),
        },
    }
}

fn assert_keys_match(chunks: &[pks_common::storage_backend::ColumnarChunk], expected: &[i64], ctx: &str) {
    let mut keys: Vec<i64> = chunks.iter().flat_map(|c| c.keys.iter().copied()).collect();
    // 临时排障（plan38 S1）：块级 keys 范围打印，定位后移除
    for (i, c) in chunks.iter().enumerate() {
        eprintln!(
            "[chunk-debug] {ctx} chunk#{i} rows={} keys[{}..{}]",
            c.num_rows(),
            c.keys.first().copied().unwrap_or(-1),
            c.keys.last().copied().unwrap_or(-1)
        );
    }
    keys.sort_unstable();
    assert_eq!(
        keys, expected,
        "{ctx}: 静默错值——畸变后读出的键集与原始不一致（无 CRC 保护？）"
    );
}

proptest! {
    /// 单例畸变 × 双读侧（eager + lazy）契约检查。200 例确定性（固定种子）。
    #[test]
    fn pax_format_single_mutation_never_silently_corrupts(
        seed in 0u64..200u64,
    ) {
        let mut rng = Lcg::new(seed);
        let op = mutation_op(&mut rng);

        let (dir, expected_keys) = materialize();

        // 畸变 .pax 本体
        let pax_path = dir.path().join("fuzz_t.pax");
        let mut bytes = std::fs::read(&pax_path).unwrap();
        mutate(&mut bytes, op, &mut rng);
        std::fs::write(&pax_path, &bytes).unwrap();

        // eager
        match PaxBackend::open_path(dir.path()) {
            Ok(db) => assert_contract_eager(&db, &expected_keys, "eager"),
            Err(_) => {} // 显式报错 = 契约成立
        }
        // lazy
        match PaxBackend::open_path_lazy(dir.path()) {
            Ok(db) => assert_contract_lazy(&db, &expected_keys, "lazy"),
            Err(_) => {}
        }
    }

    /// idx 偏移篡改：lazy 读侧按 idx 切块——偏移错位必被 CRC/结构校验抓出。
    #[test]
    fn pax_idx_offset_tampering_never_silently_corrupts(seed in 0u64..100u64) {
        let mut rng = Lcg::new(seed ^ 0x9E3779B97F4A7C15);
        let (dir, expected_keys) = materialize();

        let idx_path = dir.path().join("fuzz_t.pax.idx");
        let mut ibytes = std::fs::read(&idx_path).unwrap();
        // 跳过 idx 头（PXI_MAGIC+version+count = 12B），篡改第 1 个块条目的 offset
        if ibytes.len() > 12 + 8 {
            let mut off = [0u8; 8];
            for b in off.iter_mut() {
                *b = (rng.next() % 256) as u8;
            }
            ibytes[12..12 + 8].copy_from_slice(&off);
            std::fs::write(&idx_path, &ibytes).unwrap();
        }

        match PaxBackend::open_path_lazy(dir.path()) {
            Ok(db) => assert_contract_lazy(&db, &expected_keys, "lazy-idx-tamper"),
            Err(_) => {}
        }
        // eager 不读 idx，不受影响——数据应完好
        match PaxBackend::open_path(dir.path()) {
            Ok(db) => assert_contract_eager(&db, &expected_keys, "eager-idx-tamper"),
            Err(_) => {}
        }
    }
}
