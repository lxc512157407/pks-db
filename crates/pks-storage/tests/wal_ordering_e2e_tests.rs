//! pax.wal 保序端到端判据测试（决策文档 2026-10-02 §七 最小验证第 2 项）。
//!
//! 判据：崩溃恢复后，同 key 终值必须等于**最后提交**（该 key 最大 LSN 条目）的值。
//!
//! 背景：`backend_wal.rs` 的 CR-2026-09-06-D2 注释与
//! `docs/design/oltp-track-decision-20261002.md` §三 均记载"LSN 分配与
//! channel send 有交错窗口……已登记未修"。但 `group_commit.rs` 的
//! CR-2026-09-06-D4（commit c1c22c1d，2026-09-06）已用 send_gate 将
//! "分配 LSN → checksum → send"全程串行化，物理序恒 = LSN 序。
//! WAL 层已有 `test_wal_concurrent_lsn_monotonic`（物理序单调）覆盖 D4；
//! 本测试补**语义判据**：并发交错 UPDATE 同一批 key → 不 save（save 会
//! wal_checkpoint 截断增量）→ 重开回放 → 每 key 终值 == WAL 文件中该 key
//! **最大 LSN** 条目的值。
//!
//! ground truth 直接从 WAL 文件导出（key→max_lsn 的 ver），不在写侧观测
//! ——写侧读全局 LSN 存在他线程写入插队的观测竞态，会把别人的 LSN 记到
//! 自己头上（首版测试即因此误报）。若 D2 旧缺陷仍在（物理序≠LSN 序），
//! 回放按物理文件序 apply，同 key last-write-wins 会回放出旧值终态，
//! 本测试即红。

use std::collections::HashMap;
use std::sync::Arc;

use pks_common::entity::{EntityDef, FieldDef, FieldType};
use pks_common::storage_backend::StorageBackend;
use pks_storage::pax_backend::{PaxBackend, PaxWalOp};
use pks_storage::wal::WalReader;

fn entity() -> EntityDef {
    EntityDef {
        table_name: "ord_wal".into(),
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
                name: "ver".into(),
                field_type: FieldType::I64,
                ..Default::default()
            },
        ],
        ..Default::default()
    }
}

/// 从 op 提取 ver（Insert 全行 / Update 部分行都带 ver 列）。
fn ver_of(op: &PaxWalOp) -> Option<i64> {
    match op {
        PaxWalOp::Insert(row) | PaxWalOp::Update(row) => {
            row.get("ver").and_then(|v| v.as_i64())
        }
        PaxWalOp::Delete => None,
    }
}

/// 判据主测试：并发 UPDATE 同 key 集合，恢复后终值 = 最后提交值。
#[test]
fn wal_replay_same_key_final_value_equals_last_commit() {
    let dir = tempfile::tempdir().unwrap();
    let db = Arc::new(PaxBackend::open_path(dir.path()).unwrap());
    db.create_table(&entity()).unwrap();
    assert!(db.wal_is_enabled(), "open_path 必须开 WAL（否则测不到回放）");

    const KEYS: i64 = 8;
    const THREADS: usize = 8;
    const ROUNDS: usize = 40;

    // 基线行（insert 也进 WAL；ver=0 为初始态）
    for k in 0..KEYS {
        let mut row = HashMap::new();
        row.insert("id".to_string(), serde_json::json!(k));
        row.insert("status".to_string(), serde_json::json!("init"));
        row.insert("ver".to_string(), serde_json::json!(0));
        db.insert("ord_wal", k, row).unwrap();
    }

    // 并发交错 UPDATE：每线程每轮写全部 key，ver 全局唯一（t*ROUNDS+r+1）。
    // update 是同步 WAL 写（STORAGE-005），返回即已 fsync。
    let handles: Vec<_> = (0..THREADS)
        .map(|t| {
            let db = db.clone();
            std::thread::spawn(move || {
                for r in 0..ROUNDS {
                    for k in 0..KEYS {
                        let ver = (t * ROUNDS + r) as i64 + 1;
                        let mut row = HashMap::new();
                        row.insert("status".to_string(), serde_json::json!("updated"));
                        row.insert("ver".to_string(), serde_json::json!(ver));
                        StorageBackend::update(&*db, "ord_wal", k, row).expect("update failed");
                    }
                }
            })
        })
        .collect();
    for h in handles {
        h.join().unwrap();
    }

    // ── ground truth：从 WAL 文件导出 key→最大 LSN 条目的 ver ──
    let wal_path = dir.path().join("pax.wal");
    let reader = WalReader::open(&wal_path).expect("open pax.wal");
    let mut last_commit: HashMap<i64, i64> = HashMap::new(); // key -> ver@max_lsn
    let mut max_lsn_of: HashMap<i64, u64> = HashMap::new();
    let mut prev_lsn: u64 = 0;
    let mut physical_monotonic = true;
    let mut entries_seen = 0usize;
    for entry in reader {
        let e = entry.expect("WAL 帧读取失败（并发写后文件不应有撕裂帧）");
        // 附带断言物理序单调（e2e 层面复核 D4，与 wal::tests 单测互补）
        if e.lsn.0 <= prev_lsn {
            physical_monotonic = false;
        }
        prev_lsn = e.lsn.0;
        let pe = match pks_storage::pax_backend::PaxWalEntry::decode(&e.data) {
            Ok(pe) => pe,
            Err(_) => continue, // barrier 空 entry（table=""）等非数据帧
        };
        if pe.table != "ord_wal" {
            continue;
        }
        entries_seen += 1;
        if let Some(ver) = ver_of(&pe.op) {
            let better = max_lsn_of
                .get(&pe.key)
                .map(|&l| e.lsn.0 > l)
                .unwrap_or(true);
            if better {
                max_lsn_of.insert(pe.key, e.lsn.0);
                last_commit.insert(pe.key, ver);
            }
        }
    }
    assert!(
        physical_monotonic,
        "WAL 物理序出现 LSN 倒置（D4 send_gate 失效）"
    );
    assert!(
        entries_seen >= (KEYS * (ROUNDS as i64 + 1)) as usize,
        "WAL 数据帧不全：{entries_seen} < 基线 {KEYS} + 更新 {}",
        KEYS as usize * ROUNDS
    );

    // ── 崩溃模拟：不 save（save 会 wal_checkpoint 截断），直接重开回放 ──
    drop(db);
    let restored = PaxBackend::open_path(dir.path()).unwrap();

    let mut failures = Vec::new();
    for k in 0..KEYS {
        let want = last_commit[&k];
        let row = StorageBackend::get(&restored, "ord_wal", k)
            .expect("get failed")
            .unwrap_or_else(|| panic!("key {k} 缺失：WAL 回放未恢复该行"));
        let got = row.get("ver").and_then(|v| v.as_i64()).unwrap_or(-1);
        if got != want {
            failures.push(format!(
                "key {k}: got ver={got}, want(last-commit@lsn={}) ver={want}",
                max_lsn_of[&k]
            ));
        }
    }
    assert!(
        failures.is_empty(),
        "WAL 回放保序失效（{} 个 key 终值≠最后提交值）：\n{}",
        failures.len(),
        failures.join("\n")
    );
}
