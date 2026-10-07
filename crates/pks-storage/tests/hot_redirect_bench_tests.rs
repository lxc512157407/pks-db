//! 热区写重定向原型基准（决策文档 2026-10-02 §七 最小验证第 1 项）。
//!
//! 假设：UPDATE 现状路径（`update_with_txn__shell`：热区命中则改热区，但
//! **无条件**再对冷区 PAX `update_row` 原地改——每字段 `ColumnBlock::set`
//! 对 finalized 块是 O(n) unfinalize + 每字段 `compute_zone_map` 全列重扫）
//! 是 UPDATE 吞吐瓶颈；改为"读合并→整行进热区→跳过冷区改写"（Delta 写
//! 重定向，rotate 时 `drop_duplicate_rows_in_blocks` 已内建冷热同 key
//! 去重）可把冷区更新从每 op O(block) 降到 O(1) 追加。
//!
//! 本文件是**原型验证**：B 路径以测试内 helper 复刻产品 update 语义但跳过
//! `PaxTable::update_row`（不动产品代码——产品化需处理 rotate 触发/投机列
//! 失效等，属 plan 范畴）。判据：
//! 1. 吞吐对照（ops/s，同数据同 key 集）；
//! 2. 正确性：B 路径写完后 (a) get 读值正确（热区优先）(b) save→reopen
//!    后读值正确（rotate 去重生效，终值=最后更新）。

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Instant;

use pks_common::entity::{EntityDef, FieldDef, FieldType};
use pks_common::storage_backend::StorageBackend;
use pks_storage::pax_backend::PaxBackend;

fn entity() -> EntityDef {
    EntityDef {
        table_name: "orders".into(),
        fields: vec![
            FieldDef {
                name: "id".into(),
                field_type: FieldType::I64,
                primary_key: true,
                ..Default::default()
            },
            FieldDef {
                name: "status".into(),
                field_type: FieldType::String,
                ..Default::default()
            },
            FieldDef {
                name: "amount".into(),
                field_type: FieldType::F64,
                ..Default::default()
            },
            FieldDef {
                name: "ver".into(),
                field_type: FieldType::I64,
                ..Default::default()
            },
        ],
        ..Default::default()
    }
}

/// 建表并灌 N 行**冷区**数据（insert 后 save→reopen，确保行都在 PAX 块里，
/// 热区为空——模拟"存量订单表"形态，UPDATE 全部走冷区命中路径）。
fn setup_cold(dir: &std::path::Path, n: i64) -> PaxBackend {
    let db = PaxBackend::open_path(dir).unwrap();
    db.create_table(&entity()).unwrap();
    for k in 0..n {
        let mut row = HashMap::new();
        row.insert("id".to_string(), serde_json::json!(k));
        row.insert("status".to_string(), serde_json::json!("paid"));
        row.insert("amount".to_string(), serde_json::json!(100.0 + k as f64));
        row.insert("ver".to_string(), serde_json::json!(0));
        db.insert("orders", k, row).unwrap();
    }
    db.save(dir).unwrap();
    drop(db);
    // 重开：全部行已在 .pax 冷区（save 的 Phase-5 强制 rotate 语义，
    // backend_persist.rs:38 注释钉死"保证磁盘只有列存"），热区为空。
    PaxBackend::open_path(dir).unwrap()
}

/// B 路径原型：UPDATE = 读旧行（get 热区优先/冷区兜底）→ 合并更新 →
/// **整行写回 bitcask 热区**（绕过 PaxBackend 的任何 update_row /
/// insert 回写），冷区 PAX 零触碰。
///
/// 与产品 `update_with_txn__shell` 的差异**仅一处**：最后一跳从
/// "热区 update + PAX update_row 原地改" 改为 "热区整行 replace"。
/// WAL 记账在产品化时按 update 语义补（原型先量测纯路径收益）。
fn update_redirect(db: &PaxBackend, table: &str, key: i64, values: HashMap<String, serde_json::Value>) {
    let old = StorageBackend::get(db, table, key)
        .unwrap()
        .expect("重定向前置：key 必须存在（原型限定，产品化需处理 insert-upsert 分流）");
    // 合并：旧行 + 更新（更新胜出）。Row→HashMap 用 into_hashmap（位置列+系统列全展开）
    let mut merged: HashMap<String, serde_json::Value> = (*old).clone().into_hashmap();
    for (k, v) in &values {
        merged.insert(k.clone(), v.clone());
    }
    // 直写热区（bitcask_diag 为 #[doc(hidden)] 测试专用口，BATCH-46）：
    // replace 语义 = 整行覆盖，热区副本成为该 key 的最新版本；冷区旧行
    // 由读路径"热区优先"遮蔽、由 rotate 的 drop_duplicate_rows_in_blocks
    // 在搬运时去重。
    StorageBackend::replace(db.bitcask_diag(), table, key, merged).unwrap();
}

const N_ROWS: i64 = 20_000;
const N_UPDATES: usize = 5_000;

/// A/B 吞吐对照 + B 路径正确性三重验证。
#[test]
fn hot_redirect_update_bench_and_correctness() {
    let dur = |name: &str, f: &mut dyn FnMut()| {
        let t = Instant::now();
        f();
        let d = t.elapsed();
        println!(
            "[hot-redirect-bench] {name}: {:>8.1} ms ({:>7.0} ops/s)",
            d.as_secs_f64() * 1000.0,
            N_UPDATES as f64 / d.as_secs_f64()
        );
    };

    // ── A：产品现状路径 ──
    let dir_a = tempfile::tempdir().unwrap();
    let db_a = Arc::new(setup_cold(dir_a.path(), N_ROWS));
    dur("A 产品路径 (热区改+PAX原地改)", &mut || {
        for i in 0..N_UPDATES as i64 {
            let k = i % N_ROWS;
            let mut v = HashMap::new();
            v.insert("status".to_string(), serde_json::json!("shipped"));
            v.insert("ver".to_string(), serde_json::json!(i));
            StorageBackend::update(&*db_a, "orders", k, v).unwrap();
        }
    });
    // A 正确性锚点：最后一轮更新的 key 读值正确
    {
        let k = (N_UPDATES as i64 - 1) % N_ROWS;
        let row = StorageBackend::get(&*db_a, "orders", k).unwrap().unwrap();
        assert_eq!(row.get("ver").and_then(|v| v.as_i64()), Some(N_UPDATES as i64 - 1));
    }
    drop(db_a);

    // ── B：重定向原型路径 ──
    let dir_b = tempfile::tempdir().unwrap();
    let db_b = Arc::new(setup_cold(dir_b.path(), N_ROWS));
    dur("B 重定向原型 (整行进热区,跳过PAX)", &mut || {
        for i in 0..N_UPDATES as i64 {
            let k = i % N_ROWS;
            let mut v = HashMap::new();
            v.insert("status".to_string(), serde_json::json!("shipped"));
            v.insert("ver".to_string(), serde_json::json!(i));
            update_redirect(&db_b, "orders", k, v);
        }
    });

    // ── B 正确性验证：内存读（热区优先）──
    let k_last = (N_UPDATES as i64 - 1) % N_ROWS;
    {
        let row = StorageBackend::get(&*db_b, "orders", k_last).unwrap().unwrap();
        assert_eq!(
            row.get("ver").and_then(|v| v.as_i64()),
            Some(N_UPDATES as i64 - 1),
            "B 路径内存读：最后更新的 key 终值错误"
        );
        assert_eq!(row.get("status").and_then(|v| v.as_str()), Some("shipped"));
        let amt = row.get("amount").and_then(|v| v.as_f64()).unwrap();
        assert!(
            (amt - (100.0 + k_last as f64)).abs() < 1e-9,
            "B 路径合并错误：未更新字段 amount 被污染 ({amt})"
        );
    }
    // save/reopen 持久化闭环（2026-10-03 rotate 旧让位新修复后补齐）：
    // 终值=最后更新（diag 测试同判据），行数守恒。
    db_b.save(dir_b.path()).unwrap();
    drop(db_b);
    {
        let db = PaxBackend::open_path(dir_b.path()).unwrap();
        let row = StorageBackend::get(&db, "orders", k_last).unwrap().unwrap();
        assert_eq!(
            row.get("ver").and_then(|v| v.as_i64()),
            Some(N_UPDATES as i64 - 1),
            "B 路径 save/reopen：rotate 旧让位新后终值错误"
        );
        let cnt = db
            .scan_columns("orders", &[])
            .unwrap()
            .iter()
            .map(|c| c.num_rows())
            .sum::<usize>();
        assert_eq!(cnt as i64, N_ROWS, "B 路径 save/reopen：行数守恒失败");
    }

    // ── C：重定向 + 同步 WAL 记账（公平持久化对照）──
    // 产品化路径每 op 还要记一条 Update WAL（同步 fsync）。B 臂不含此成本，
    // C 臂补上以分解 A 的成本构成（WAL fsync vs PAX update_row）。
    use pks_storage::pax_backend::PaxWalEntry;
    use pks_storage::wal::{GroupCommitWal, WalConfig, WalEntry, WalLsn, WalOpType, TxnId};
    let dir_c = tempfile::tempdir().unwrap();
    let db_c = Arc::new(setup_cold(dir_c.path(), N_ROWS));
    let wal = GroupCommitWal::new(WalConfig::new(&dir_c.path().join("bench_c.wal"))).unwrap();
    dur("C 重定向+同步WAL (公平对照)", &mut || {
        for i in 0..N_UPDATES as i64 {
            let k = i % N_ROWS;
            let mut v = HashMap::new();
            v.insert("status".to_string(), serde_json::json!("shipped"));
            v.insert("ver".to_string(), serde_json::json!(i));
            update_redirect(&db_c, "orders", k, v.clone());
            // 与产品 wal_append 同构：编码 PaxWalOp::Update → 同步 write 等 fsync
            let data = PaxWalEntry {
                table: "orders".into(),
                key: k,
                op: pks_storage::pax_backend::PaxWalOp::Update(v),
            }
            .encode();
            wal.write(WalEntry::new(
                WalLsn(0),
                TxnId(0),
                WalLsn(0),
                WalOpType::Update,
                "orders".into(),
                k,
                data,
            ))
            .unwrap();
        }
    });
    drop(wal);
    drop(db_c);
}
