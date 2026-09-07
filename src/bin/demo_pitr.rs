// ─────────────────────────────────────────────────────────────────────────────
// PKS-DB PITR（Point-in-Time Recovery）演示
//
// 展示 WAL 层的时间旅行能力：
//   1. 写入一组事务（Begin → Insert → Update → Delete → Commit）
//   2. 记录每个操作的 LSN
//   3. 关闭 WAL，用 WalReader 回放
//   4. 演示 "AS OF LSN" 语义：只回放到指定 LSN，看到该时刻的数据库状态
//
// 运行方式：
//   cargo run --bin demo_pitr
// ─────────────────────────────────────────────────────────────────────────────

use std::collections::HashMap;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use pks_db::storage::wal::group_commit::GroupCommitWal;
use pks_db::storage::wal::reader::WalReader;
use pks_db::storage::wal::types::{TxnId, WalConfig, WalEntry, WalLsn, WalOpType};

// ── 工具函数 ────────────────────────────────────────────────────────────────

fn section(title: &str) {
    println!("\n╔═══════════════════════════════════════════════════════════════╗");
    println!("║  {:<63}║", title);
    println!("╚═══════════════════════════════════════════════════════════════╝");
}

fn print_entry(idx: usize, entry: &WalEntry) {
    let data_hex = hex::encode(&entry.data);
    let data_str = String::from_utf8_lossy(&entry.data);
    let preview = data_str.get(..40).unwrap_or(data_str.as_ref());
    println!(
        "   [{:02}] LSN={:<4} op={:<8} table={:<10} key={:<6} data={}",
        idx,
        entry.lsn.0,
        format!("{:?}", entry.op_type),
        entry.table,
        entry.key,
        preview,
    );
    if entry.data.len() > 40 {
        println!(
            "         ... ({} bytes total, hex={}...)",
            entry.data.len(),
            data_hex.get(..16).unwrap_or(data_hex.as_str())
        );
    }
}

fn wal_path(temp_dir: &Path) -> PathBuf {
    temp_dir.join("pitr_demo.wal")
}

// ── 核心逻辑 ────────────────────────────────────────────────────────────────

#[derive(Debug, Clone)]
struct DemoRecord<'a> {
    table: &'a str,
    key: i64,
    payload: Vec<u8>,
    op: WalOpType,
}

fn build_records() -> Vec<DemoRecord<'static>> {
    vec![
        DemoRecord {
            table: "users",
            key: 1,
            payload: b"name=Alice;age=30".to_vec(),
            op: WalOpType::Insert,
        },
        DemoRecord {
            table: "users",
            key: 2,
            payload: b"name=Bob;age=25".to_vec(),
            op: WalOpType::Insert,
        },
        DemoRecord {
            table: "users",
            key: 1,
            payload: b"name=Alice;age=31".to_vec(),
            op: WalOpType::Update,
        },
        DemoRecord {
            table: "users",
            key: 2,
            payload: b"name=Bob;age=26".to_vec(),
            op: WalOpType::Update,
        },
        DemoRecord {
            table: "users",
            key: 2,
            payload: b"".to_vec(),
            op: WalOpType::Delete,
        },
        DemoRecord {
            table: "orders",
            key: 100,
            payload: b"item=laptop;qty=1".to_vec(),
            op: WalOpType::Insert,
        },
    ]
}

/// 写入测试事务，返回每个操作对应的 LSN
fn write_test_wal(path: &Path) -> io::Result<Vec<u64>> {
    let config = WalConfig::new(path);
    let wal = GroupCommitWal::new(config)?;

    let mut lsns = Vec::new();

    // 事务 Begin
    let begin_lsn = wal.write(WalEntry::new(
        WalLsn(0),
        TxnId(0),
        WalLsn(0),
        WalOpType::Begin,
        "global".into(),
        0,
        vec![],
    ))?;
    lsns.push(begin_lsn);
    println!(
        "   WAL 写入: Begin                           → LSN {}",
        begin_lsn
    );

    // DML 操作
    let records = build_records();
    for rec in records.iter().take(5) {
        let lsn = wal.write(WalEntry::new(
            WalLsn(0),
            TxnId(0),
            WalLsn(0),
            rec.op,
            rec.table.into(),
            rec.key,
            rec.payload.clone(),
        ))?;
        lsns.push(lsn);
        println!(
            "   WAL 写入: {:?} {}/{}                    → LSN {}",
            rec.op, rec.table, rec.key, lsn
        );
    }

    // 事务 Commit
    let commit_lsn = wal.write(WalEntry::new(
        WalLsn(0),
        TxnId(0),
        WalLsn(0),
        WalOpType::Commit,
        "global".into(),
        0,
        vec![],
    ))?;
    lsns.push(commit_lsn);
    println!(
        "   WAL 写入: Commit                          → LSN {}",
        commit_lsn
    );

    // 额外插入（不在事务内，展示独立操作）
    let extra_lsn = wal.write(WalEntry::new(
        WalLsn(0),
        TxnId(0),
        WalLsn(0),
        WalOpType::Insert,
        "orders".into(),
        101,
        b"item=phone;qty=2".to_vec(),
    ))?;
    lsns.push(extra_lsn);
    println!(
        "   WAL 写入: Insert orders/101              → LSN {}",
        extra_lsn
    );

    drop(wal);
    // GroupCommitWal 后台线程在 drop 时 flush 剩余条目。
    // 为确保 fsync 完成，sleep 一小段时间（生产代码应使用显式 flush API）。
    std::thread::sleep(std::time::Duration::from_millis(100));

    // 强制同步文件到磁盘
    if let Ok(file) = std::fs::File::open(path) {
        let _ = file.sync_all();
    }

    Ok(lsns)
}

/// 完整回放 WAL（打印所有条目）
fn replay_full(path: &Path) -> io::Result<Vec<WalEntry>> {
    let reader = WalReader::open(path)?;
    let mut entries = Vec::new();
    for entry in reader {
        match entry {
            Ok(e) => entries.push(e),
            Err(e) => eprintln!("   ⚠️  WAL 条目损坏，停止回放: {}", e),
        }
    }
    Ok(entries)
}

/// Point-in-Time 回放：只回放到 target_lsn（含）
fn replay_up_to_lsn(path: &Path, target_lsn: u64) -> io::Result<Vec<WalEntry>> {
    let reader = WalReader::open(path)?;
    let mut entries = Vec::new();
    for entry in reader {
        match entry {
            Ok(e) => {
                if e.lsn.0 > target_lsn {
                    break;
                }
                entries.push(e);
            }
            Err(e) => eprintln!("   ⚠️  WAL 条目损坏，停止回放: {}", e),
        }
    }
    Ok(entries)
}

/// 根据回放条目重建数据库状态（内存中的 key-value 快照）
fn reconstruct_state(entries: &[WalEntry]) -> HashMap<(String, i64), Vec<u8>> {
    let mut state = HashMap::new();
    for entry in entries {
        if matches!(entry.op_type, WalOpType::Insert | WalOpType::Update) {
            state.insert((entry.table.clone(), entry.key), entry.data.clone());
        } else if matches!(entry.op_type, WalOpType::Delete) {
            state.remove(&(entry.table.clone(), entry.key));
        }
    }
    state
}

fn print_state(label: &str, state: &HashMap<(String, i64), Vec<u8>>) {
    println!("\n   📊 {} 数据库状态：", label);
    if state.is_empty() {
        println!("      （空）");
    } else {
        for ((table, key), data) in state.iter() {
            let val = String::from_utf8_lossy(data);
            println!("      {}/{} = {}", table, key, val);
        }
    }
}

// ── 主流程 ───────────────────────────────────────────────────────────────────

fn main() {
    println!("╔═══════════════════════════════════════════════════════════════╗");
    println!("║        PKS-DB PITR 演示 — Point-in-Time Recovery            ║");
    println!("║        WAL 层时间旅行：写 → 关闭 → 回放 → AS OF LSN        ║");
    println!("╚═══════════════════════════════════════════════════════════════╝");

    // 1. 准备临时目录
    let temp_dir = std::env::temp_dir().join("pks-pitr-demo");
    let _ = fs::create_dir_all(&temp_dir);
    let path = wal_path(&temp_dir);
    println!("\n📁 WAL 文件路径: {}", path.display());

    // 2. 写入测试事务
    section("阶段 1：写入 WAL（模拟 1 个事务 + 1 条独立操作）");
    let lsns = write_test_wal(&path).expect("WAL 写入失败");
    println!(
        "\n   ✅ 共写入 {} 个条目，LSN 范围: {} ~ {}",
        lsns.len(),
        lsns.first().copied().unwrap_or(0),
        lsns.last().copied().unwrap_or(0)
    );

    // 3. 完整回放
    section("阶段 2：完整 WAL 回放（所有条目）");
    let all_entries = replay_full(&path).expect("WAL 回放失败");
    println!("   共回放 {} 个条目：", all_entries.len());
    for (i, entry) in all_entries.iter().enumerate() {
        print_entry(i, entry);
    }

    // 4. Point-in-Time 回放 — 模拟 "AS OF LSN 4"（事务已提交，但 orders/101 尚未写入）
    // write_test_wal 固定写 5 条（Begin/Insert/Update/Delete/Commit），index 4 = Commit
    let target_lsn = match lsns.get(4) {
        Some(&lsn) => lsn,
        None => {
            eprintln!("WAL 条目数不足（期望 5 条 Commit 序列，实际 {} 条）", lsns.len());
            std::process::exit(1);
        }
    };
    section(&format!(
        "阶段 3：Point-in-Time 回放（AS OF LSN {}）",
        target_lsn
    ));
    let pitr_entries = replay_up_to_lsn(&path, target_lsn).expect("PITR 回放失败");
    println!(
        "   回放 {} 个条目（LSN <= {}）：",
        pitr_entries.len(),
        target_lsn
    );
    for (i, entry) in pitr_entries.iter().enumerate() {
        print_entry(i, entry);
    }

    // 5. 重建数据库状态
    section(&format!(
        "阶段 4：重建 AS OF LSN {} 的数据库状态",
        target_lsn
    ));
    let state = reconstruct_state(&pitr_entries);
    print_state(&format!("LSN {}（事务已提交）", target_lsn), &state);

    // 6. 完整数据库状态（对比）
    section("阶段 5：完整数据库状态（回放全部 WAL）");
    let full_state = reconstruct_state(&all_entries);
    print_state("全部 LSN", &full_state);

    // 7. 清理
    let _ = fs::remove_dir_all(&temp_dir);

    // 8. 总结
    println!("\n═══════════════════════════════════════════════════════════════");
    println!("🎯 PITR 演示完成");
    println!();
    println!("   关键 takeaways：");
    println!("   1. WAL 是唯一真相来源：所有 Insert/Update/Delete 顺序记录");
    println!("   2. WalReader 可按 LSN 顺序回放，支持 AS OF LSN 语义");
    println!("   3. reconstruct_state() 从 WAL 重建任意时间点的数据库快照");
    println!("   4. 生产级 PITR 需要：");
    println!("      - 定期 Checkpoint（截断 WAL 起点）");
    println!("      - WAL 归档（S3 冷存储）");
    println!("      - LSN 索引（快速定位 target_lsn 在 WAL 文件中的偏移）");
    println!("      - 查询层集成（SQL: SELECT * FROM t AS OF LSN 1234）");
    println!();
    println!("   对标竞品：");
    println!("   - PostgreSQL: WAL + pg_rewind / PITR（需归档 + recovery.conf）");
    println!("   - MySQL: Binlog + flashback（需 binlog 格式 ROW）");
    println!("   - PKS-DB:   WAL + WalReader，原生 Rust 实现，零外部工具");
}
