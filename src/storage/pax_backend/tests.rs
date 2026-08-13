/// PAX 存储引擎测试
use super::*;
use crate::entity::{EntityDef, FieldDef, FieldType};
use crate::storage::pks_backend::{CompactValue, StorageBackend};
use std::sync::Mutex;

// STATIC_OK: 测试串行锁
/// 串行化环境变量测试，避免并行测试冲突
static ENV_LOCK: Mutex<()> = Mutex::new(());

fn make_test_entity() -> EntityDef {
    EntityDef {
        table_name: "users".into(),
        fields: vec![
            FieldDef {
                name: "id".into(),
                field_type: FieldType::I64,
                primary_key: true,
                ..Default::default()
            },
            FieldDef {
                name: "name".into(),
                field_type: FieldType::String,
                ..Default::default()
            },
            FieldDef {
                name: "age".into(),
                field_type: FieldType::I64,
                ..Default::default()
            },
            FieldDef {
                name: "salary".into(),
                field_type: FieldType::F64,
                ..Default::default()
            },
            FieldDef {
                name: "status".into(),
                field_type: FieldType::String,
                ..Default::default()
            },
        ],
        relations: HashMap::new(),
        mode: Default::default(),
    }
}

fn make_user_values(id: i64) -> HashMap<String, Value> {
    let mut m = HashMap::new();
    m.insert("id".into(), serde_json::json!(id));
    m.insert("name".into(), serde_json::json!(format!("user_{id}")));
    m.insert("age".into(), serde_json::json!(25 + id % 50));
    m.insert(
        "salary".into(),
        serde_json::json!(50000.0 + id as f64 * 100.0),
    );
    m.insert("status".into(), serde_json::json!("active"));
    m
}

#[test]
fn test_pax_insert_and_get() {
    let backend = PaxBackend::new();
    backend.create_table(&make_test_entity()).unwrap();
    backend.insert("users", 1, make_user_values(1)).unwrap();
    let row = backend.get("users", 1).unwrap().unwrap();
    assert_eq!(row.key, 1);
    assert_eq!(row.get("name").unwrap().as_str(), Some("user_1"));
}

/// V2 二进制直解路径性能测试：10 万行 insert_binary → rotate_hot_to_cold
///
/// --- 审计备注（测试质量 🔴-6） ---
/// 本测试为百万行级性能基准，运行耗时长，不适合进入常规 CI 测试套件。
/// 故标记 `#[ignore]`。如需验证性能回归，应手动运行：
///   cargo test bench_v2_direct_decode_100k --features storage-tests -- --ignored
#[test]
#[ignore]
fn bench_v2_direct_decode_100k() {
    let backend = PaxBackend::new();
    backend.create_table(&make_test_entity()).unwrap();

    let n = 1_000_000i64;
    // 写入热区（V2 二进制格式）—— 批量路径
    let t0 = std::time::Instant::now();
    let batch_size = 10_000;
    for start in (0..n).step_by(batch_size) {
        let end = (start + batch_size as i64).min(n);
        let rows: Vec<(i64, Vec<CompactValue>)> = (start..end)
            .map(|i| {
                (
                    i,
                    vec![
                        CompactValue::I64(i),
                        CompactValue::String(format!("user_{i}")),
                        CompactValue::I64(25 + i % 50),
                        CompactValue::F64(50000.0 + i as f64 * 100.0),
                        CompactValue::String("active".into()),
                    ],
                )
            })
            .collect();
        let refs: Vec<(i64, &[CompactValue])> =
            rows.iter().map(|(k, v)| (*k, v.as_slice())).collect();
        backend.insert_many_binary("users", &refs).unwrap();
    }
    let write_us = t0.elapsed().as_micros();

    // rotate：V2 直解 → 列存 block
    let t1 = std::time::Instant::now();
    let count = backend.rotate_hot_to_cold("users").unwrap();
    let rotate_us = t1.elapsed().as_micros();

    // 验证正确性
    assert!(count > 0, "rotate 应返回写入行数");
    let row = backend.get("users", 999999).unwrap().unwrap();
    assert_eq!(row.key, 999999);
    assert_eq!(row.get("name").unwrap().as_str(), Some("user_999999"));

    eprintln!(
        "\n===== V2 直解 bench (批量写入) =====\n  写入热区: {} rows in {:.1} ms ({:.0} rows/s)\n  rotate (V2直解): {:.1} ms ({:.0} rows/s)\n  总计: {:.1} ms\n",
        n,
        write_us as f64 / 1000.0,
        n as f64 / (write_us as f64 / 1_000_000.0),
        rotate_us as f64 / 1000.0,
        count as f64 / (rotate_us as f64 / 1_000_000.0),
        (write_us + rotate_us) as f64 / 1000.0,
    );
}

/// rotate 阶段分解 bench：scan / build / register / delete 各占多少
///
/// --- 审计备注（测试质量 🔴-6） ---
/// 百万行级 rotate 性能基准，运行耗时长，不适合常规 CI。
/// 标记 `#[ignore]`，按需手动运行：
///   cargo test bench_rotate_stages_100k --features storage-tests -- --ignored
#[test]
#[ignore]
fn bench_rotate_stages_100k() {
    use crate::storage::binary_codec::FORMAT_V2;
    use crate::storage::columnar_store::BLOCK_SIZE;
    use crate::storage::pks_backend::StorageBackend;

    let backend = PaxBackend::new();
    backend.create_table(&make_test_entity()).unwrap();

    let n = 1_000_000i64;
    // 批量写入热区
    let batch_size = 10_000;
    for start in (0..n).step_by(batch_size) {
        let end = (start + batch_size as i64).min(n);
        let rows: Vec<(i64, Vec<CompactValue>)> = (start..end)
            .map(|i| {
                (
                    i,
                    vec![
                        CompactValue::I64(i),
                        CompactValue::String(format!("user_{i}")),
                        CompactValue::I64(25 + i % 50),
                        CompactValue::F64(50000.0 + i as f64 * 100.0),
                        CompactValue::String("active".into()),
                    ],
                )
            })
            .collect();
        let refs: Vec<(i64, &[CompactValue])> =
            rows.iter().map(|(k, v)| (*k, v.as_slice())).collect();
        backend.insert_many_binary("users", &refs).unwrap();
    }

    // --- 阶段 1: scan ---
    let t_scan = std::time::Instant::now();
    let raw_rows = backend.scan_raw_fmt_bitcask("users").unwrap();
    let scan_ms = t_scan.elapsed().as_secs_f64() * 1000.0;

    // --- 阶段 2: build blocks ---
    let mut v2_rows: Vec<(i64, &[u8])> = Vec::with_capacity(raw_rows.len());
    for (key, fmt, payload) in &raw_rows {
        if *fmt == FORMAT_V2 {
            v2_rows.push((*key, payload.as_slice()));
        }
    }

    let t_build = std::time::Instant::now();
    let table_arc = backend.tables.get("users").unwrap().clone();
    let t = table_arc.lock();
    use rayon::prelude::*;
    let blocks: Vec<_> = v2_rows
        .par_chunks(BLOCK_SIZE)
        .map(|chunk| {
            crate::storage::pax_backend::PaxTable::build_block_from_raw_v2(
                chunk,
                &t.field_names,
                &t.field_types,
            )
        })
        .collect();
    drop(t);
    let build_ms = t_build.elapsed().as_secs_f64() * 1000.0;

    // --- 阶段 3: register ---
    let t_reg = std::time::Instant::now();
    {
        let table_ref = backend.tables.get("users").unwrap();
        let mut t = table_ref.lock();
        for block in blocks {
            t.register_block(block);
        }
    }
    let reg_ms = t_reg.elapsed().as_secs_f64() * 1000.0;

    // --- 阶段 4: delete（生产路径已异步，这里仅记录参考） ---
    let t_del = std::time::Instant::now();
    for (key, _, _) in &raw_rows {
        let _ = StorageBackend::delete_binary(&backend.bitcask, "users", *key);
    }
    let del_ms = t_del.elapsed().as_secs_f64() * 1000.0;

    // 生产同步路径 = scan + build + register（delete 已异步不阻塞）
    let sync_ms = scan_ms + build_ms + reg_ms;
    eprintln!(
        "\n===== rotate 阶段分解 ({} rows) =====\n  scan (含 to_vec):  {:>7.1} ms  ({:.0}%)\n  build (par_chunks): {:>7.1} ms  ({:.0}%)\n  register:           {:>7.1} ms  ({:.0}%)\n  --- 以上为生产同步路径: {:.1} ms ---\n  delete (异步,参考):  {:>7.1} ms\n",
        n,
        scan_ms,
        scan_ms / sync_ms * 100.0,
        build_ms,
        build_ms / sync_ms * 100.0,
        reg_ms,
        reg_ms / sync_ms * 100.0,
        sync_ms,
        del_ms,
    );
}

/// 写入热区分解 bench：serialize vs WAL append vs index update
///
/// --- 审计备注（测试质量 🔴-6） ---
/// 百万行级写入性能基准，运行耗时长，不适合常规 CI。
/// 标记 `#[ignore]`，按需手动运行：
///   cargo test bench_write_stages_1m --features storage-tests -- --ignored
#[test]
#[ignore]
fn bench_write_stages_1m() {
    use crate::storage::bitcask_backend::serialize::row_codec::serialize_values_safe;
    use crate::storage::pks_backend::StorageBackend;

    let backend = PaxBackend::new();
    backend.create_table(&make_test_entity()).unwrap();

    let n = 1_000_000i64;
    let batch_size = 10_000;

    // 准备所有行数据
    let all_rows: Vec<(i64, Vec<CompactValue>)> = (0..n)
        .map(|i| {
            (
                i,
                vec![
                    CompactValue::I64(i),
                    CompactValue::String(format!("user_{i}")),
                    CompactValue::I64(25 + i % 50),
                    CompactValue::F64(50000.0 + i as f64 * 100.0),
                    CompactValue::String("active".into()),
                ],
            )
        })
        .collect();

    let field_names: Vec<String> = backend
        .tables
        .get("users")
        .map(|e| {
            let t = e.value().lock();
            t.field_names.clone()
        })
        .unwrap_or_default();
    let schema_available = true;

    // --- 阶段 1: 纯 serialize（CompactValue → V2 binary）---
    let t_ser = std::time::Instant::now();
    let mut all_payloads: Vec<Vec<u8>> = Vec::with_capacity(n as usize);
    for (key, values) in &all_rows {
        let data = serialize_values_safe(*key, &field_names, values, schema_available);
        all_payloads.push(data);
    }
    let ser_ms = t_ser.elapsed().as_secs_f64() * 1000.0;

    // --- 阶段 2: 纯 WAL append（engine.insert_many）---
    // 准备 sealed pairs
    let t_seal = std::time::Instant::now();
    let pairs: Vec<(Vec<u8>, Vec<u8>)> = all_payloads
        .iter()
        .zip(all_rows.iter())
        .map(|(data, (key, _))| {
            let sealed = backend.bitcask.seal_value_bytes(data).unwrap();
            (key.to_le_bytes().to_vec(), sealed)
        })
        .collect();
    let seal_ms = t_seal.elapsed().as_secs_f64() * 1000.0;

    let t_wal = std::time::Instant::now();
    for chunk in pairs.chunks(batch_size) {
        let _ = backend.bitcask.engine.insert_many("users", chunk);
    }
    let wal_ms = t_wal.elapsed().as_secs_f64() * 1000.0;

    eprintln!(
        "\n===== 写入热区分解 ({} rows) =====\n  serialize (CompactValue→V2): {:>7.1} ms  ({:.0}%)\n  seal (加密/封装):            {:>7.1} ms  ({:.0}%)\n  WAL append (insert_many):    {:>7.1} ms  ({:.0}%)\n  总计:                        {:>7.1} ms\n",
        n,
        ser_ms,
        ser_ms / (ser_ms + seal_ms + wal_ms) * 100.0,
        seal_ms,
        seal_ms / (ser_ms + seal_ms + wal_ms) * 100.0,
        wal_ms,
        wal_ms / (ser_ms + seal_ms + wal_ms) * 100.0,
        ser_ms + seal_ms + wal_ms,
    );
}

#[test]
fn test_pax_rotate_and_get() {
    let backend = PaxBackend::new();
    backend.create_table(&make_test_entity()).unwrap();
    for i in 0..2000i64 {
        backend.insert("users", i, make_user_values(i)).unwrap();
    }
    let row = backend.get("users", 500).unwrap().unwrap();
    assert_eq!(row.key, 500);
    assert_eq!(row.get("name").unwrap().as_str(), Some("user_500"));
    let row = backend.get("users", 1999).unwrap().unwrap();
    assert_eq!(row.key, 1999);
}

#[test]
fn test_pax_scan() {
    let backend = PaxBackend::new();
    backend.create_table(&make_test_entity()).unwrap();
    for i in 0..100i64 {
        backend.insert("users", i, make_user_values(i)).unwrap();
    }
    let rows = backend.scan("users").unwrap();
    assert_eq!(rows.len(), 100);
}

#[test]
fn test_pax_scan_projected() {
    let backend = PaxBackend::new();
    backend.create_table(&make_test_entity()).unwrap();
    for i in 0..100i64 {
        backend.insert("users", i, make_user_values(i)).unwrap();
    }
    let rows = backend
        .scan_projected("users", &["name".into(), "age".into()])
        .unwrap();
    assert_eq!(rows.len(), 100);
    assert_eq!(rows[0].values.len(), 2);
}

#[test]
fn test_pax_update() {
    let backend = PaxBackend::new();
    backend.create_table(&make_test_entity()).unwrap();
    backend.insert("users", 1, make_user_values(1)).unwrap();
    for i in 2..2000i64 {
        backend.insert("users", i, make_user_values(i)).unwrap();
    }
    let mut updates = HashMap::new();
    updates.insert("name".into(), serde_json::json!("updated_user"));
    backend.update("users", 1, updates).unwrap();
    let row = backend.get("users", 1).unwrap().unwrap();
    assert_eq!(row.get("name").unwrap().as_str(), Some("updated_user"));
}

#[test]
fn test_pax_delete() {
    let backend = PaxBackend::new();
    backend.create_table(&make_test_entity()).unwrap();
    for i in 0..2000i64 {
        backend.insert("users", i, make_user_values(i)).unwrap();
    }
    backend.delete("users", 500).unwrap();
    assert!(backend.get("users", 500).unwrap().is_none());
    let rows = backend.scan("users").unwrap();
    assert_eq!(rows.len(), 1999);
}

#[test]
fn test_pax_scan_filtered() {
    let backend = PaxBackend::new();
    backend.create_table(&make_test_entity()).unwrap();
    for i in 0..100i64 {
        let mut vals = make_user_values(i);
        if i % 2 == 0 {
            vals.insert("status".into(), serde_json::json!("inactive"));
        }
        backend.insert("users", i, vals).unwrap();
    }
    let mut filters = HashMap::new();
    filters.insert("status".into(), serde_json::json!("inactive"));
    let rows = backend.scan_filtered("users", &filters).unwrap();
    assert_eq!(rows.len(), 50);
}

#[test]
fn test_pax_batch_insert() {
    let backend = PaxBackend::new();
    backend.create_table(&make_test_entity()).unwrap();
    let rows: Vec<(i64, HashMap<String, Value>)> =
        (0..5000i64).map(|i| (i, make_user_values(i))).collect();
    backend.insert_many("users", &rows).unwrap();
    let all = backend.scan("users").unwrap();
    assert_eq!(all.len(), 5000);
    let row = backend.get("users", 2500).unwrap().unwrap();
    assert_eq!(row.get("name").unwrap().as_str(), Some("user_2500"));
}

#[test]
fn test_pax_secure_column_chunk_persist_and_load() {
    let _guard = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    // SAFETY: ENV_LOCK 互斥锁确保同一时间只有一个测试修改环境变量，
    // 避免了多线程环境变量操作的数据竞争，因此 unsafe 调用是安全的。
    unsafe {
        std::env::set_var("PKSDB_SM4_KEY", "0123456789abcdef0123456789abcdef");
        std::env::set_var("PKSDB_SECURE_RECORD", "1");
        std::env::set_var("PKSDB_SECURE_PAX", "1");
        std::env::set_var("PKSDB_CRYPTO_PROVIDER", "internal");
    }

    let dir = tempfile::tempdir().unwrap();
    let backend = PaxBackend::new();
    let entity = make_test_entity();
    backend.create_table(&entity).unwrap();
    for i in 0..2i64 {
        backend.insert("users", i, make_user_values(i)).unwrap();
    }
    backend.save(dir.path()).unwrap();

    let pax_path = dir.path().join("users.pax");
    let bytes = std::fs::read(&pax_path).unwrap();
    assert!(bytes.windows(4).any(|w| w == b"PKSC"));

    let table = super::utils::load_table_from_file(&pax_path, &entity).unwrap();
    let rows = table.scan_all();
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[1].get("name").unwrap().as_str(), Some("user_1"));

    // SAFETY: 仍持有 ENV_LOCK 互斥锁保护，环境变量清理操作安全。
    unsafe {
        std::env::remove_var("PKSDB_SECURE_PAX");
        std::env::remove_var("PKSDB_SECURE_RECORD");
        std::env::remove_var("PKSDB_CRYPTO_PROVIDER");
        std::env::remove_var("PKSDB_SM4_KEY");
    }
}

#[test]
fn test_pax_bitcask_insert_get() {
    let backend = PaxBackend::new();
    backend.create_table(&make_test_entity()).unwrap();

    // insert_binary 现在走 bitcask 热区，不再走原 WAL+micro_batch 路径。
    let values = [
        CompactValue::I64(1),
        CompactValue::String("user_1".into()),
        CompactValue::I64(26),
        CompactValue::F64(50100.0),
        CompactValue::String("active".into()),
    ];
    backend.insert_binary("users", 1, &values).unwrap();

    // get 先查 bitcask 热区，预期直接命中。
    let row = backend.get("users", 1).unwrap().unwrap();
    assert_eq!(row.key, 1);
    assert_eq!(row.get("name").unwrap().as_str(), Some("user_1"));
}
