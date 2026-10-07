/// PAX 存储引擎测试
use super::*;
use crate::columnar_store::types::ColumnValue;
use crate::pax_backend::utils::CompressionAlgo;
use pks_common::entity::{EntityDef, FieldDef, FieldType};
use pks_common::storage_backend::StorageBackend;
use pks_common::value::CompactValue;
use std::sync::Mutex;

// STATIC_OK: 测试串行锁
/// 串行化环境变量测试，避免并行测试冲突
static ENV_LOCK: Mutex<()> = Mutex::new(());

/// RAII 环境变量 guard：drop 时（含 panic 展开）自动清理 secure 相关环境变量，
/// 防止 panic 路径泄漏 `PKSDB_SECURE_PAX=1` 等状态污染同进程后续测试。
struct EnvGuard;
impl Drop for EnvGuard {
    fn drop(&mut self) {
        // SAFETY: ENV_LOCK 持有期间 drop 必先于锁释放（guard 生命域内嵌于锁），
        // 同一时间只有一个线程操作环境变量。
        unsafe {
            std::env::remove_var("PKSDB_SECURE_PAX");
            std::env::remove_var("PKSDB_SECURE_RECORD");
            std::env::remove_var("PKSDB_CRYPTO_PROVIDER");
            std::env::remove_var("PKSDB_SM4_KEY");
        }
    }
}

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
        cluster_by: None,
        ..Default::default()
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
    use crate::columnar_store::BLOCK_SIZE;
    use pks_common::binary_codec::FORMAT_V2;
    use pks_common::storage_backend::StorageBackend;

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
            crate::pax_backend::PaxTable::build_block_from_raw_v2(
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
    use pks_bitcask::bitcask_backend::serialize::row_codec::serialize_values_safe;
    use pks_common::storage_backend::StorageBackend;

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

/// P2x 修复：secure provider 依赖 crypto-gm feature，feature 关闭时无 Provider 实现。
/// panic 时 RAII guard 自动清理环境变量，防止泄漏到后续测试。
#[cfg(feature = "crypto-gm")]
#[test]
fn test_pax_secure_column_chunk_persist_and_load() {
    let _lock = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let _guard = EnvGuard;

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
    // RAII guard 在函数结束时自动清理环境变量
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

/// P2x 回归（热区更新静默丢失）：insert_binary 小批量把行写进 bitcask 热区，
/// get() 优先查热区——update_binary 不同步热区时，热区行的更新永远读回旧值。
/// 修复后 update_binary 对仍在热区的行同步 bitcask，读回新值。
#[test]
fn test_pax_bitcask_update_reads_back_new_value() {
    let backend = PaxBackend::new();
    backend.create_table(&make_test_entity()).unwrap();

    let values = [
        CompactValue::I64(1),
        CompactValue::String("user_1".into()),
        CompactValue::I64(26),
        CompactValue::F64(50100.0),
        CompactValue::String("active".into()),
    ];
    backend.insert_binary("users", 1, &values).unwrap();

    // 更新 name：传完整 5 值数组（位置序对齐 entity 字段序，name=索引 1 新值，
    // 其余保持原值——compact_values_to_map 按位置对齐，部分数组会错位到前段字段）
    let updates = [
        CompactValue::I64(1),
        CompactValue::String("renamed".into()), // name (index 1)
        CompactValue::I64(26),
        CompactValue::F64(50100.0),
        CompactValue::String("active".into()),
    ];
    backend.update_binary("users", 1, &updates).unwrap();

    // 读回必须是新值（原 bug：热区未同步 → 永远读回 "user_1"）
    let row = backend.get("users", 1).unwrap().unwrap();
    assert_eq!(
        row.get("name").unwrap().as_str(),
        Some("renamed"),
        "update 后热区读回应是新值（热区同步修复）"
    );
}

/// P2x 回归（同上，update_with_txn 路径）：JSON map 形态更新热区行。
#[test]
fn test_pax_bitcask_update_with_txn_reads_back() {
    use std::collections::HashMap;

    let backend = PaxBackend::new();
    backend.create_table(&make_test_entity()).unwrap();

    let values = [
        CompactValue::I64(7),
        CompactValue::String("user_7".into()),
        CompactValue::I64(30),
        CompactValue::F64(100.0),
        CompactValue::String("idle".into()),
    ];
    backend.insert_binary("users", 7, &values).unwrap();

    let mut updates: HashMap<String, serde_json::Value> = HashMap::new();
    updates.insert("status".to_string(), serde_json::json!("busy"));
    backend
        .update_with_txn("users", 7, updates, Some("txn_hotzone_1"))
        .unwrap();

    let row = backend.get("users", 7).unwrap().unwrap();
    assert_eq!(
        row.get("status").unwrap().as_str(),
        Some("busy"),
        "update_with_txn 后热区读回应是新值"
    );
}

// ========================================================================
// Plan33 W2 — recluster 集成测试
// ========================================================================

/// 辅助：数一块内 key 列 zone 覆盖（max-min），量化聚类前后 chunk 收缩
fn key_zone_spread(backend: &PaxBackend, table: &str, key: &str) -> Vec<i64> {
    let table_arc = backend.tables.get(table).unwrap();
    let t = table_arc.lock();
    let col = t.field_index.get(key).copied().unwrap();
    let mut spreads = Vec::new();
    for b in &t.blocks {
        if let Some(cb) = b.columns.get(col)
            && let Some(zm) = &cb.zone_map
            && let (ColumnValue::I64(min), ColumnValue::I64(max)) = (&zm.min, &zm.max)
        {
            spreads.push(max - min);
        }
    }
    spreads
}

/// 对拍门：recluster 前后 scan 值集完全一致（聚类只重排不改数据）
#[test]
fn test_recluster_parity_scan_values_unchanged() {
    let backend = PaxBackend::new();
    backend.create_table(&make_test_entity()).unwrap();
    // 乱序插入 8000 行（键 age 随机分布，模拟未聚类写入）
    let mut keys: Vec<i64> = (0..8000).collect();
    make_rng_shuffle(&mut keys);
    for &i in &keys {
        backend.insert("users", i, make_user_values(i)).unwrap();
    }

    let before: Vec<(i64, i64)> = backend
        .scan("users")
        .unwrap()
        .into_iter()
        .map(|r| (r.key, r.get("age").unwrap().as_i64().unwrap()))
        .collect();

    let n = backend.recluster_table("users", Some("age")).unwrap();
    assert_eq!(n, 8000, "重排不应丢行");

    let after: Vec<(i64, i64)> = backend
        .scan("users")
        .unwrap()
        .into_iter()
        .map(|r| (r.key, r.get("age").unwrap().as_i64().unwrap()))
        .collect();

    // 值集对拍（顺序无关——聚类改变物理序）
    let mut b = before;
    let mut a = after;
    b.sort();
    a.sort();
    assert_eq!(a, b, "recluster 后 (key, age) 值集必须与重排前一致");
}

/// I64/U64 混合流重建门（2026-08-24 TPCH SF=0.5 B 轮实锤）：
/// recluster 全表物化会把 U 列块（U64）与 I 列块（I64）混进同一 chunk，
/// `build_gen_i64_fast` 只认 I64 时 U64 行被静默标 null+清零——
/// lineitem.l_orderkey 报 non-nullable null、Q9 行数漂移。
/// 此测试直接走 insert_compact_batch（recluster 重建同路径）构造混合流。
#[test]
fn test_rebuild_mixed_i64_u64_no_null_corruption() {
    let backend = PaxBackend::new();
    backend.create_table(&make_test_entity()).unwrap();
    let table_arc = backend.tables.get("users").unwrap().clone();
    let mut t = table_arc.lock();

    // 3000 行（≥3 chunks，触发 fast-path 首扫判定）：首行 I64（fast path 选中），
    // 之后偶数行 U64——修复前这些行全部变 null+0。
    let n = 3000i64;
    let mut rows: Vec<(i64, Vec<CompactValue>)> = Vec::with_capacity(n as usize);
    for i in 0..n {
        let age = if i % 2 == 0 {
            CompactValue::U64(i as u64)
        } else {
            CompactValue::I64(i)
        };
        rows.push((
            i,
            vec![
                CompactValue::I64(i),
                CompactValue::SmallStr(pks_common::value::SmallStr::new("m").unwrap()),
                age,
                CompactValue::F64(i as f64),
            ],
        ));
    }
    t.insert_compact_batch(rows);

    // 块级断言：age 列（idx=2）不得有任何 null 位
    let mut null_bits = 0usize;
    for block in &t.blocks {
        if let Some(col) = block.columns.get(2) {
            null_bits += col.null_bitmap.iter().filter(|&&x| x).count();
        }
    }
    assert_eq!(
        null_bits, 0,
        "混合 I64/U64 流不得引入 null（fast-path U64 丢失）"
    );

    // 值级断言：scan 回的 age 值集与输入一致（无 0 冒充、无丢失）
    drop(t);
    let mut ages: Vec<i64> = backend
        .scan("users")
        .unwrap()
        .into_iter()
        .map(|r| r.get("age").unwrap().as_i64().unwrap())
        .collect();
    ages.sort();
    let expect: Vec<i64> = (0..n).collect();
    assert_eq!(ages, expect, "age 值集必须原样保留");
}

/// 删除语义门：重排前删除的行不得复活（recluster = 压实）
#[test]
fn test_recluster_compacts_deleted_rows() {
    let backend = PaxBackend::new();
    backend.create_table(&make_test_entity()).unwrap();
    for i in 0..3000i64 {
        backend.insert("users", i, make_user_values(i)).unwrap();
    }
    // 删 500 行（先于 recluster，且删除行散布各块）
    for i in (0..3000i64).step_by(6) {
        backend.delete("users", i).unwrap();
    }
    let alive_before = backend.scan("users").unwrap().len();
    assert_eq!(alive_before, 2500);

    let n = backend.recluster_table("users", Some("age")).unwrap();
    assert_eq!(n, 2500, "返回值应为存活行数（删除行压实）");

    let alive_after = backend.scan("users").unwrap().len();
    assert_eq!(alive_after, 2500, "删除行不得复活");
    assert!(backend.get("users", 0).unwrap().is_none());
    assert!(backend.get("users", 6).unwrap().is_none());
    assert!(backend.get("users", 1).unwrap().is_some());
}

/// 量化门：聚类后 age 列块内 zone 覆盖必须显著收缩（乱序 vs 按 age 聚类）
#[test]
fn test_recluster_zone_map_shrinks() {
    let backend = PaxBackend::new();
    backend.create_table(&make_test_entity()).unwrap();
    let mut keys: Vec<i64> = (0..8000).collect();
    make_rng_shuffle(&mut keys);
    for &i in &keys {
        backend.insert("users", i, make_user_values(i)).unwrap();
    }
    // 默认开下（sort_cold_flush_by_pk）单行走 bitcask、不直写 pax，冷区须由
    // rotate 物化；否则 `key_zone_spread` 读不到任何冷块。强制旋转得到 PK 升序冷布局。
    backend.rotate_hot_to_cold_force("users").unwrap();

    // 乱序态：每块 age 覆盖接近全域（age = 25 + id%50 ∈ [25,74]）
    let before = key_zone_spread(&backend, "users", "age");
    assert!(!before.is_empty(), "旋转后应有块存在");
    let avg_before: f64 = before.iter().map(|&s| s as f64).sum::<f64>() / before.len() as f64;
    // 乱序写入 → 块内 age 基本铺满 [25,74]，平均覆盖应接近 49（(50-1)）
    assert!(
        avg_before > 40.0,
        "乱序态平均 zone 覆盖应铺满大半值域，实测 {avg_before}"
    );

    backend.recluster_table("users", Some("age")).unwrap();
    let after = key_zone_spread(&backend, "users", "age");
    let avg_after: f64 = after.iter().map(|&s| s as f64).sum::<f64>() / after.len() as f64;
    // 聚类态：8000 行 / 50 个 age 值 → 每块 ~160 同值行，覆盖应接近 0
    assert!(
        avg_after < avg_before / 4.0,
        "聚类后平均 zone 覆盖应 < 乱序态 1/4：before={avg_before}, after={avg_after}"
    );
}

/// 错误面：不存在的键 / 不支持的类型（Str）拒绝；None 清键不炸
#[test]
fn test_recluster_rejects_bad_key() {
    let backend = PaxBackend::new();
    backend.create_table(&make_test_entity()).unwrap();
    for i in 0..100i64 {
        backend.insert("users", i, make_user_values(i)).unwrap();
    }
    // 不存在的列
    assert!(
        backend
            .recluster_table("users", Some("no_such_col"))
            .is_err()
    );
    // Str 列 v1 不支持
    assert!(backend.recluster_table("users", Some("name")).is_err());
    // 不存在的表
    assert!(backend.recluster_table("ghost", Some("age")).is_err());
    // None = 清键，合法
    assert!(backend.recluster_table("users", None).is_ok());
}

/// 对分诊断：不带 recluster 的 flush→load（隔离 W1 尾 TLV vs W2 重排）
#[test]
fn test_pax_flush_load_plain_roundtrip() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("users.pax");
    let path_nocomp = dir.path().join("users_nc.pax");

    {
        let backend = PaxBackend::new();
        backend.create_table(&make_test_entity()).unwrap();
        for i in 0..2000i64 {
            backend.insert("users", i, make_user_values(i)).unwrap();
        }
        // 默认开下单行走 bitcask，须旋转物化冷区才能 flush 出 2000 行（否则 pax 空表）。
        backend.rotate_hot_to_cold_force("users").unwrap();
        let entity = make_test_entity();
        let fnames: Vec<String> = entity.fields.iter().map(|f| f.name.clone()).collect();
        let t = backend.tables.get("users").unwrap();
        let mut t = t.lock();
        crate::pax_backend::utils::flush_table_to_file(&mut t, &path, &fnames).unwrap();
        crate::pax_backend::utils::flush_table_to_file_with(
            &mut t,
            &path_nocomp,
            &fnames,
            CompressionAlgo::None,
        )
        .unwrap();
    }

    // 不压缩对照：若过 → 断裂在压缩框；若也挂 → 断裂在更基础处
    let entity = make_test_entity();
    let t_nc = crate::pax_backend::utils::load_table_from_file(&path_nocomp, &entity).unwrap();
    assert_eq!(t_nc.total_rows, 2000);

    let t = crate::pax_backend::utils::load_table_from_file(&path, &entity).unwrap();
    assert_eq!(t.cluster_by, None);
    assert_eq!(t.total_rows, 2000);
}

/// .pax v3 门：recluster 后 save → load，cluster_by 声明经尾 TLV 往返
#[test]
fn test_recluster_cluster_by_persists_across_save_load() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("users.pax");

    {
        let backend = PaxBackend::new();
        backend.create_table(&make_test_entity()).unwrap();
        for i in 0..2000i64 {
            backend.insert("users", i, make_user_values(i)).unwrap();
        }
        backend.recluster_table("users", Some("age")).unwrap();
        let entity = make_test_entity();
        let t = backend.tables.get("users").unwrap();
        let mut t = t.lock();
        crate::pax_backend::utils::flush_table_to_file(
            &mut t,
            &path,
            &entity
                .fields
                .iter()
                .map(|f| f.name.clone())
                .collect::<Vec<_>>(),
        )
        .unwrap();
    }

    // v1.13 裁决：v5 盘上不再持久化聚类键（TLV 尾段终结）——cluster_by 由
    // EntityDef 表级承载，load 从 entity 恢复。此处 entity 未带 cluster_by
    // （模拟旧 schema），load 后内存态 cluster_by 应为 None 而非读盘。
    let entity = make_test_entity();
    let t = crate::pax_backend::utils::load_table_from_file(&path, &entity).unwrap();
    assert_eq!(t.cluster_by, None, "v5 无尾段——cluster_by 不再读盘");
    // 数据也在（尾段终结不影响数据完整性）
    assert_eq!(t.total_rows, 2000);

    // EntityDef 承载路径：schema 带 cluster_by → load 恢复
    let mut entity2 = make_test_entity();
    entity2.cluster_by = Some("age".into());
    let t2 = crate::pax_backend::utils::load_table_from_file(&path, &entity2).unwrap();
    assert_eq!(
        t2.cluster_by.as_deref(),
        Some("age"),
        "v5 的 cluster_by 由 EntityDef 表级承载，load 从 schema 恢复"
    );
}

/// plan33 tiered 重置门：重排前有块被淘汰到 warm 层，重排后新块不得
/// 从 warm/cold 捞回旧数据（block_idx 复用陷阱）。
///
/// 构造：表灌 2000 行 → 手动 demote 块 0 到 warm（旧数据副本）→
/// recluster（重建块 0）→ promote_block(0) 必须返回 None（warm 无残留）。
/// 修复前：recluster 不清 tiered，后续淘汰回提会捞回重排前旧副本。
#[test]
fn test_recluster_resets_tiered_state() {
    let backend = PaxBackend::new();
    backend.create_table(&make_test_entity()).unwrap();
    for i in 0..2000i64 {
        backend.insert("users", i, make_user_values(i)).unwrap();
    }

    // 手动把块 0 demote 到 warm 层（模拟内存压力淘汰；无 persistence
    // 不会到 cold，warm 即可复现 idx 复用陷阱）
    let table_arc = backend.tables.get("users").unwrap();
    {
        let mut t = table_arc.lock();
        let mut keys = Vec::new();
        let mut deleted = Vec::new();
        let mut row_count = 0usize;
        let mut columns: Vec<crate::columnar_store::ColumnBlock> = Vec::new();
        if let Some(b) = t.blocks.get(0) {
            keys = b.keys.clone();
            deleted = b.deleted.clone();
            row_count = b.row_count;
            columns = b.columns.clone();
        }
        t.tiered.demote_block(0, keys, deleted, row_count, &columns);
        // 此处 warm_blocks[0] 持有重排前的旧数据副本
    }

    // 重排（修复后应整替 tiered → warm_blocks 清空）
    let n = backend.recluster_table("users", Some("age")).unwrap();
    assert_eq!(n, 2000);

    {
        let mut t = table_arc.lock();
        // warm 层不得残留 idx 0（修复前 promote 可捞回旧数据 = 数据回退）
        let promoted = t.tiered.promote_block(0);
        assert!(
            promoted.is_none(),
            "recluster 后 warm 层不得残留旧块 idx（数据回退陷阱）"
        );
    }
    // 重排后读路径仍正确
    let row = backend.get("users", 500).unwrap().unwrap();
    assert_eq!(row.get("name").unwrap().as_str(), Some("user_500"));
}

/// plan33 事务拒绝门：活跃事务期间 recluster 拒绝（409 语义）
#[test]
fn test_recluster_rejected_during_active_txn() {
    use pks_common::storage_backend::StorageBackend as _;

    let backend = PaxBackend::new();
    backend.create_table(&make_test_entity()).unwrap();
    for i in 0..100i64 {
        backend.insert("users", i, make_user_values(i)).unwrap();
    }

    // 开一个事务占位（storage 层 trait 方法）
    let txn = StorageBackend::begin(&backend, "plan33-txn").expect("begin txn");

    let res = backend.recluster_table("users", Some("age"));
    assert!(
        res.is_err(),
        "活跃事务期间 recluster 必须拒绝，实际 Ok({res:?})"
    );
    let err_str = format!("{:?}", res.unwrap_err());
    assert!(
        err_str.contains("Transaction") || err_str.contains("active transaction"),
        "错误应为事务冲突语义：{err_str}"
    );

    // 回滚后放行
    StorageBackend::rollback(&backend, &txn.txn_id).expect("rollback");
    assert!(backend.recluster_table("users", Some("age")).is_ok());
}

/// plan33 W3 旋转吞吐门：聚类开/关的 rotate 全程耗时差 <15%。
/// 数据集 10 万行二进制（触发 register_binary_blocks 的排序挂载路径），
/// 同数据集 A/B 两表（未设键 vs 设键），force 旋转计时对比。
#[test]
#[ignore] // 大数据量计时门：cargo test rotate_throughput_gate -- --ignored --test-threads=1
fn rotate_throughput_gate() {
    use pks_common::storage_backend::StorageBackend;

    let n = 100_000i64;

    // 批量 8000 行 < BULK_THRESHOLD(8192)：数据走 bitcask 热区 → rotate
    // 真正执行（≥8192 会走 bulk_insert_columnar 直写列存、绕过旋转路径）。
    let build_batch = |prefix: &str| -> Vec<Vec<(i64, Vec<CompactValue>)>> {
        let mut keys: Vec<i64> = (0..n).collect();
        make_rng_shuffle(&mut keys);
        keys.chunks(8_000)
            .map(|chunk| {
                chunk
                    .iter()
                    .map(|&i| {
                        (
                            i,
                            vec![
                                CompactValue::I64(i),
                                CompactValue::String(format!("{prefix}_{i}")),
                                CompactValue::I64(25 + i % 50),
                                CompactValue::F64(50000.0 + i as f64 * 100.0),
                                CompactValue::String("active".into()),
                            ],
                        )
                    })
                    .collect()
            })
            .collect()
    };

    // A：未设键（对照组）
    let backend_a = PaxBackend::new();
    backend_a.create_table(&make_test_entity()).unwrap();
    for batch in build_batch("a") {
        let refs: Vec<(i64, &[CompactValue])> =
            batch.iter().map(|(k, v)| (*k, v.as_slice())).collect();
        backend_a.insert_many_binary("users", &refs).unwrap();
    }
    let t_a = std::time::Instant::now();
    backend_a.rotate_hot_to_cold_force("users").unwrap();
    let ms_a = t_a.elapsed().as_secs_f64() * 1000.0;

    // B：设键。v1 设键通道是 recluster_table——先灌少量行设键，删光，
    // 再灌全量（PaxTable 上的键声明不随行删丢）。
    // 键用 id（idx=0）：键列前无 Str 物理列，旋转排序真实执行
    // （age 前有 name Str 列，会触发整窗放弃——那测的是跳过路径）。
    let backend_b = PaxBackend::new();
    backend_b.create_table(&make_test_entity()).unwrap();
    for i in 0..10i64 {
        backend_b.insert("users", i, make_user_values(i)).unwrap();
    }
    backend_b.recluster_table("users", Some("id")).unwrap();
    for i in 0..10i64 {
        backend_b.delete("users", i).unwrap();
    }
    backend_b.rotate_hot_to_cold_force("users").unwrap(); // 清残留热区
    for batch in build_batch("b") {
        let refs: Vec<(i64, &[CompactValue])> =
            batch.iter().map(|(k, v)| (*k, v.as_slice())).collect();
        backend_b.insert_many_binary("users", &refs).unwrap();
    }
    let t_b = std::time::Instant::now();
    backend_b.rotate_hot_to_cold_force("users").unwrap();
    let ms_b = t_b.elapsed().as_secs_f64() * 1000.0;

    // 键声明在位性核验 + 排序真实生效核验（id 键乱序写入 → 块内 id 单调）
    let tb = backend_b.tables.get("users").unwrap();
    {
        let t = tb.lock();
        assert_eq!(t.cluster_by.as_deref(), Some("id"));
        for b in &t.blocks {
            let ids: Vec<i64> = b.keys.to_vec();
            let mut sorted = ids.clone();
            sorted.sort();
            assert_eq!(ids, sorted, "聚类后块内 id 应单调（排序路径真实执行）");
        }
    }

    let overhead = (ms_b - ms_a).abs() / ms_a.max(1.0) * 100.0;
    eprintln!("ROTATE_GATE: plain={ms_a:.1}ms clustered={ms_b:.1}ms overhead={overhead:.1}%");
    assert!(
        overhead < 15.0,
        "聚类旋转开销 {overhead:.1}% 超门 15%（plain={ms_a:.1}ms clustered={ms_b:.1}ms）"
    );
}

/// 乱序 shuffle（xorshift，无外部依赖；测试数据打乱足够）
fn make_rng_shuffle(v: &mut [i64]) {
    let mut state: u64 = 0x9E3779B97F4A7C15;
    let mut next = || {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        state
    };
    for i in (1..v.len()).rev() {
        let j = (next() % (i as u64 + 1)) as usize;
        v.swap(i, j);
    }
}

// ── plan33 验收 #3：chunk 数量化门（同谓词下聚类 chunk < 非聚类 50%）──

/// 同范围谓词下，按 age 聚类的表 `scan_columns_pruned` 命中 chunk 数
/// 必须显著少于乱序表（plan33 §验收 #3——20260825-todo 🟠-4 缺口）。
/// 机制：乱序写入每块 age zone 铺满全域 → 谓词 age∈[30,40] 全块命中；
/// 聚类后同值聚块 → 只有少数块 zone 与谓词相交。
#[test]
fn test_pruned_chunk_count_clustered_vs_unsorted() {
    use pks_common::storage_backend::{NumericOrStr, RangeBound, RangeHint};

    // 谓词：age ∈ [30, 40]（含端点）
    let mut hints = std::collections::HashMap::new();
    hints.insert(
        "age".to_string(),
        RangeHint {
            low: Some(RangeBound::Inclusive(NumericOrStr::I64(30))),
            high: Some(RangeBound::Inclusive(NumericOrStr::I64(40))),
        },
    );
    let fields = vec!["id".to_string(), "age".to_string()];

    let count_pruned_chunks = |backend: &PaxBackend| -> usize {
        backend
            .scan_columns_pruned("users", &fields, &hints)
            .unwrap()
            .len()
    };

    // 乱序表（对照组）：16000 行 = 16 块（BLOCK_SIZE=1024），乱序态每块
    // age zone 铺满 [25,74] -> 谓词 age∈[30,40] 全 16 块命中
    let unsorted = PaxBackend::new();
    unsorted.create_table(&make_test_entity()).unwrap();
    // 对照组须走「固定 BLOCK_SIZE 非聚类冷布局」：sort 开关打开时单行走 bitcask、
    // rotate 用 adaptive_block_size（大块），会与聚类侧（recluster 固定 1024）的块粒度
    // 不对齐，使「聚类减少 chunk」的判据失真。故显式关开关，单行走 pax 固定块——
    // 这正是默认翻面前的自然非聚类布局，与聚类侧粒度一致、比较公平。
    unsorted.set_sort_cold_flush_by_pk(false);
    let mut keys: Vec<i64> = (0..16000).collect();
    make_rng_shuffle(&mut keys);
    for &i in &keys {
        unsorted.insert("users", i, make_user_values(i)).unwrap();
    }
    let n_unsorted = count_pruned_chunks(&unsorted);

    // 聚类表（实验组）：同数据同插入序，多一步按 age 重排。16000 行 / 50 个
    // age 值 = 每值 320 行，按 age 聚块后谓词覆盖的 11 个值 ≈ 2~4 块
    let clustered = PaxBackend::new();
    clustered.create_table(&make_test_entity()).unwrap();
    for &i in &keys {
        clustered.insert("users", i, make_user_values(i)).unwrap();
    }
    clustered.recluster_table("users", Some("age")).unwrap();
    let n_clustered = count_pruned_chunks(&clustered);

    assert!(n_unsorted > 0, "乱序表剪枝后应有 chunk（zone 全域命中）");
    assert!(
        n_clustered * 2 < n_unsorted,
        "plan33 验收 #3：聚类 chunk ({n_clustered}) 应 < 非聚类 ({n_unsorted}) 的 50%"
    );
}

// ══════════════════════════════════════════════════════════════════
// 块帧层往返回归（2026-09-07）：v4/v5 帧读路径（read_region 消费方）
// 此前零测试覆盖——编码层 tests（pax_compress/encoding/tests.rs）只测
// encode/decode_column，不测块帧布局。清扫重构曾在 read_region 引入游标
// 错位回归（头 9 字节被 take_slice 推进后丢弃，头字段从 payload 区错位
// 读取），单测全绿但 TPC-H 全 22 查询 lazy 读失败。本组测试钉住该层。
// ═════════════════════════════ ×1024+31（跨块边界）——已并入下方测试
/// 流式写（PaxStreamTableWriter）→ lazy 读（LazyPaxSource::read_block）全
/// 帧布局往返：覆盖 v5 FORBP 帧（I64 窄值域）+ Lz4 压缩档，TPC-H 物化与
/// 查询的同款路径。行数 1024×2+31，跨块边界。
#[test]
fn pax_stream_lazy_roundtrip_forbp_frame() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("orders.pax");
    let entity = EntityDef {
        table_name: "orders".into(),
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
        ],
        ..Default::default()
    };
    const TOTAL: usize = 1024 * 2 + 31;
    // —— I64 窄值域触发 v5 FORBP 帧（read_region 消费方）：
    //    qty ∈ 1..=50，位移后位宽 < 8 字节的 0.75 阈值
    let mut writer = crate::pax_backend::utils::pax_stream::PaxStreamTableWriter::create(
        &path,
        &entity,
        TOTAL as u64,
        CompressionAlgo::Lz4,
        true,
    )
    .unwrap();
    for i in 0..TOTAL as i64 {
        let row = serde_json::json!({
            "id": i,
            "qty": (i % 50) as i64 + 1, // 窄域：FOR+BP 必选
            "price": (i as f64) * 0.01,
        });
        writer.push_row(i, row).unwrap();
    }
    let blocks_written = writer.finish().unwrap();
    assert!(blocks_written >= 2, "应至少跨 2 块（2079 行 / 块 1024）");

    // lazy 打开（mmap 不驻留，按需读块——TPC-H 失败路径同款）
    let src = crate::pax_backend::utils::pax_lazy::LazyPaxSource::open(&path, &entity).unwrap();
    assert_eq!(src.num_blocks(), blocks_written as usize);

    for bi in 0..src.num_blocks() {
        let Some(block) = src.read_block(bi, None).unwrap() else {
            panic!("块 {bi} 不应被剪枝");
        };
        assert_eq!(
            block.columns.len(),
            3,
            "列数必须 = 字段数（flatten 回归守卫）"
        );
        let lo = bi * 1024;
        let hi = ((bi + 1) * 1024).min(TOTAL);
        for r in lo..hi {
            let row = r - lo;
            assert_eq!(block.keys[row], r as i64);
            assert_eq!(
                block.columns[1].get(row),
                Some(ColumnValue::I64((r as i64 % 50) + 1))
            );
            let price = (r as f64) * 0.01;
            match block.columns[2].get(row) {
                Some(ColumnValue::F64(v)) => assert!((v - price).abs() < 1e-9),
                other => panic!("price 列行 {row} 应为 F64，得到 {other:?}"),
            }
        }
    }
}
