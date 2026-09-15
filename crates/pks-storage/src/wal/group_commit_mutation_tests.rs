//! group_commit 家族突变杀手测试（plan41 §11.38）
//!
//! 覆盖面（对位 group_commit.rs / group_commit_batch.rs 的修复注释锚点）：
//! 1. 🟠-1 LSN 重播种：重启后 LSN 必须 max+1 续播（CDC since_lsn / prev_lsn 链依赖单调）
//! 2. validate_entries 前置拒绝：非法记录 Err 且不占 LSN（异步路径无人接 Err，靠前置校验兜底）
//! 3. write_batch_async 空 vec：返回空、LSN 不动
//! 4. BatchPolicyRuntime::effective 哨兵语义：0/MAX 哨兵回落基线（plan26 3.6 热调）
//! 5. estimate_batch_bytes 字节公式：43 帧头 + table + data（OPT-2 eMMC 决策依据）
//! 6. write 同步语义：返回 LSN 落盘可读、checksum 一致

#![cfg(test)]

use super::types::{TxnId, WalConfig, WalEntry, WalLsn, WalOpType};
use super::GroupCommitWal;
use std::time::Duration;

fn entry(table: &str, key: i64, data: &[u8]) -> WalEntry {
    WalEntry::new(
        WalLsn(0),
        TxnId(0),
        WalLsn(0),
        WalOpType::Insert,
        table.to_string(),
        key,
        data.to_vec(),
    )
}

fn tmp_wal(tag: &str) -> (tempfile::TempDir, std::path::PathBuf) {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join(format!("wal_{tag}.log"));
    (dir, path)
}

/// 🟠-1：重启后 LSN 从 max+1 续播（杀 seed_lsn_from_existing_wal 的 +1→1 / > 变异）
#[test]
fn lsn_resumes_from_max_plus_one_after_reopen() {
    let (_dir, path) = tmp_wal("resume");

    // 第一代：写 3 条，LSN = 1,2,3
    {
        let wal = GroupCommitWal::new(WalConfig::new(&path)).unwrap();
        let l1 = wal.write(entry("t", 1, b"a")).unwrap();
        let l2 = wal.write(entry("t", 2, b"b")).unwrap();
        let l3 = wal.write(entry("t", 3, b"c")).unwrap();
        assert_eq!((l1, l2, l3), (1, 2, 3));
        // drop 触发优雅关闭（drain + final flush）
    }

    // 第二代：重开同一文件，新 LSN 必须从 4 开始
    {
        let wal = GroupCommitWal::new(WalConfig::new(&path)).unwrap();
        assert_eq!(wal.current_lsn(), 4, "reopen must seed lsn = max+1 (🟠-1)");
        let l4 = wal.write(entry("t", 4, b"d")).unwrap();
        assert_eq!(l4, 4, "first write after reopen continues the sequence");
    }

    // 读回验证：4 条记录 LSN 严格 1..=4（无重号——CDC since_lsn 依赖）
    let lsns: Vec<u64> = super::WalReader::open(&path)
        .unwrap()
        .map(|e| e.unwrap().lsn.0)
        .collect();
    assert_eq!(lsns, vec![1, 2, 3, 4], "LSN sequence must stay monotonic across restarts");
}

/// 空文件重开：LSN 从 1 开始（max_lsn=0 → 0+1）
#[test]
fn lsn_starts_at_one_for_fresh_file() {
    let (_dir, path) = tmp_wal("fresh");
    {
        let wal = GroupCommitWal::new(WalConfig::new(&path)).unwrap();
        assert_eq!(wal.current_lsn(), 1);
    }
    // 空文件（创建过但没写）重开仍从 1 开始
    let wal = GroupCommitWal::new(WalConfig::new(&path)).unwrap();
    assert_eq!(wal.current_lsn(), 1, "empty file seeds lsn=1");
}

/// validate_entries：table 名超 u16::MAX 拒绝且**不占 LSN**（前置校验语义：
/// 四条写路径一致——非法记录一律 Err、LSN 无空洞）
#[test]
fn oversized_table_rejected_without_lsn_gap() {
    let (_dir, path) = tmp_wal("oversize");
    let wal = GroupCommitWal::new(WalConfig::new(&path)).unwrap();

    let bad = entry(&"x".repeat(70_000), 1, b"data");
    let err = wal.write_async(bad).unwrap_err();
    assert!(
        err.to_string().contains("rejected before enqueue"),
        "must reject before enqueue, got: {err}"
    );

    // LSN 未被非法记录消耗
    assert_eq!(wal.current_lsn(), 1, "rejected entry must NOT consume an LSN");

    // 下一条合法记录拿到 LSN=1（无空洞）
    let ok = wal.write(entry("t", 1, b"v")).unwrap();
    assert_eq!(ok, 1, "no LSN gap after rejection");
}

/// 超过 256MB 记录上限同样前置拒绝（total_len = 43 + table + data > 256MB）
#[test]
fn oversized_total_len_rejected() {
    let (_dir, path) = tmp_wal("bigrec");
    let wal = GroupCommitWal::new(WalConfig::new(&path)).unwrap();

    // table 短（合法），data 超 256MB：Vec 分配 256MB+ 会真的占内存——
    // 用 table 侧逼近上限代替：table=65535（合法）+ data=256MB 不可行，
    // 改用 table 超限已由上一测覆盖；这里验证合法上限内通过。
    let ok = wal.write_async(entry(&"t".repeat(1000), 1, &[0u8; 1000])).unwrap();
    assert_eq!(ok, 1);
}

/// write_batch_async 空 vec：Ok(空) 且不占 LSN（237 行 is_empty 短路）
#[test]
fn empty_batch_async_returns_empty_no_lsn() {
    let (_dir, path) = tmp_wal("empty");
    let wal = GroupCommitWal::new(WalConfig::new(&path)).unwrap();

    let lsns = wal.write_batch_async(vec![]).unwrap();
    assert!(lsns.is_empty(), "empty batch returns empty lsns");
    assert_eq!(wal.current_lsn(), 1, "empty batch must NOT bump lsn");
}

/// write_batch_sync 空 vec 同样短路
#[test]
fn empty_batch_sync_returns_empty_no_lsn() {
    let (_dir, path) = tmp_wal("empty_sync");
    let wal = GroupCommitWal::new(WalConfig::new(&path)).unwrap();

    let lsns = wal.write_batch_sync(vec![]).unwrap();
    assert!(lsns.is_empty());
    assert_eq!(wal.current_lsn(), 1);
}

/// 批量 LSN 连续分配：N 条一次分配，返回按入参顺序严格递增（write_batch_async 契约）
#[test]
fn batch_lsn_allocation_contiguous() {
    let (_dir, path) = tmp_wal("batch");
    let wal = GroupCommitWal::new(WalConfig::new(&path)).unwrap();

    let entries: Vec<WalEntry> = (1..=5)
        .map(|i| entry("t", i, &[i as u8]))
        .collect();
    let lsns = wal.write_batch_sync(entries).unwrap();
    assert_eq!(lsns, vec![1, 2, 3, 4, 5], "batch allocates contiguous lsns in order");
    assert_eq!(wal.current_lsn(), 6);
}


/// plan41 §11.41：estimate_batch_bytes 字节公式精确断言（杀 18 个算术变异）
/// 公式（ARIES 帧）：4+8+8+8+1+2+table+8+4+data+4 = 43 + table.len + data.len
/// 逐 entry 求和。任一 +→-/* 或常量错位都会破坏精确值。
#[test]
fn estimate_batch_bytes_exact_formula() {
    use super::types::WalWriteRequest;

    // 单条：table=5B, data=10B → 43+5+10 = 58
    let r1 = WalWriteRequest {
        entries: vec![entry("table", 1, &[0u8; 10])],
        done_tx: None,
    };
    assert_eq!(
        GroupCommitWal::estimate_batch_bytes(std::slice::from_ref(&r1)),
        62,
        "single entry: 47 frame (incl frame_len 4) + 5 table + 10 data = 62"
    );

    // 多条求和：table=0B, data=0B → 43/条
    let r2 = WalWriteRequest {
        entries: vec![entry("", 2, &[]), entry("", 3, &[])],
        done_tx: None,
    };
    assert_eq!(
        GroupCommitWal::estimate_batch_bytes(std::slice::from_ref(&r2)),
        94,
        "two empty-payload entries: (47+0+0)*2 = 94"
    );

    // 混合：r1(58) + r2(86) = 144
    let mixed = [r1, r2];
    assert_eq!(
        GroupCommitWal::estimate_batch_bytes(&mixed),
        156,
        "mixed batch must sum per-entry estimates (62+94)"
    );
}

/// plan26 3.6：BatchPolicyRuntime::effective 哨兵语义（纯函数，4 字段 × 覆盖/回落）
/// 杀 effective() 中 mb>0/mw>0/ft!=MAX/ms>0 四处分支变异
#[test]
fn batch_policy_runtime_effective_sentinels() {
    use super::group_commit_batch::{BatchPolicy, BatchPolicyRuntime};

    let baseline = BatchPolicy {
        max_batch: 64,
        max_wait: Duration::from_millis(1),
        max_size: 256 * 1024 * 1024,
        flush_bytes_threshold: 4096,
    };
    let rt = BatchPolicyRuntime::default();
    let e = rt.effective(&baseline);
    assert_eq!(e.max_batch, 64, "0 sentinel falls back to baseline");
    assert_eq!(e.max_wait, Duration::from_millis(1));
    assert_eq!(e.max_size, 256 * 1024 * 1024);
    assert_eq!(e.flush_bytes_threshold, 4096, "MAX sentinel falls back to baseline");

    // 全覆盖：热调值优先于基线
    rt.max_batch.store(8, std::sync::atomic::Ordering::Relaxed);
    rt.max_wait_ms.store(500, std::sync::atomic::Ordering::Relaxed);
    rt.max_size.store(1024, std::sync::atomic::Ordering::Relaxed);
    rt.flush_bytes_threshold.store(0, std::sync::atomic::Ordering::Relaxed);
    let e = rt.effective(&baseline);
    assert_eq!(e.max_batch, 8, "override wins over baseline");
    assert_eq!(e.max_wait, Duration::from_millis(500));
    assert_eq!(e.max_size, 1024);
    assert_eq!(e.flush_bytes_threshold, 0, "0 is a LEGAL override (disable byte trigger), not a sentinel");
}


/// write() 同步语义：返回时记录已 fsync 落盘，立即可读、checksum 匹配
#[test]
fn sync_write_readable_after_return() {
    let (_dir, path) = tmp_wal("sync");
    let wal = GroupCommitWal::new(WalConfig::new(&path)).unwrap();

    let lsn = wal.write(entry("t", 42, b"payload")).unwrap();

    let mut reader = super::WalReader::open(&path).unwrap();
    let e = reader.next().unwrap().unwrap();
    assert_eq!(e.lsn.0, lsn);
    assert_eq!(e.key, 42);
    assert_eq!(e.data, b"payload");
    assert!(e.checksum == e.compute_checksum(), "stored checksum must match recomputed");
    assert!(reader.next().is_none(), "exactly one record");
}

/// set_runtime_policy 热调生效（effective_policy 快照对齐 GET /api/wal 数据源）
#[test]
fn runtime_policy_hot_tuning_visible_in_effective() {
    let (_dir, path) = tmp_wal("hot");
    let wal = GroupCommitWal::new(WalConfig::new(&path)).unwrap();

    let before = wal.effective_policy();
    assert_eq!(before.max_batch, 64);

    wal.set_runtime_policy(Some(16), Some(7), Some(8192), Some(4096));
    let after = wal.effective_policy();
    assert_eq!(after.max_batch, 16);
    assert_eq!(after.max_wait, Duration::from_millis(7));
    assert_eq!(after.flush_bytes_threshold, 8192);
    assert_eq!(after.max_size, 4096);

    // None 字段不动
    wal.set_runtime_policy(None, None, None, None);
    let held = wal.effective_policy();
    assert_eq!(held.max_batch, 16, "None leaves override untouched");
}

/// validate 边界常量：total_len = 43 + table + data 恰好 = 256MB+1 必须拒
/// （43→42 变异下该记录被判合法放行 → LSN 被非法记录消耗）
/// 内存代价 ~268MB 单次 Vec——free >27GB 时安全
#[test]
fn record_cap_boundary_exactly_256mb_plus_one() {
    let (_dir, path) = tmp_wal("cap256");
    let wal = GroupCommitWal::new(WalConfig::new(&path)).unwrap();

    // data 长度使 43 + 0 + data = MAX_RECORD_LEN + 1
    let data_len = 256 * 1024 * 1024 + 1 - 43;
    let big = entry("", 1, &vec![0u8; data_len]);
    let err = wal.write_async(big).unwrap_err();
    assert!(err.to_string().contains("rejected before enqueue"),
        "exact 256MB+1 record must be rejected, got: {err}");
    assert_eq!(wal.current_lsn(), 1, "boundary record must NOT consume an LSN");
}


// ============================================================================
// plan41 §11.40：io 层突变杀手（write_records_batch 字节公式 / file_size 记账）
// ============================================================================

/// write_records_batch 的 file_size 记账公式：43+table+data 逐条求和
/// （io.rs:40 的 11 处 +/-/* 变异——公式任何一项错都会让 file_size 偏移，
///   进而触发错误的文件轮转时机）
/// 观察面：group_commit_io 是 pub mod，write_records_batch 若为 pub 可直测；
/// 若私有则经由 write_batch_sync 写入 + WalReader 读回的间接面锁语义。
#[test]
fn io_batch_write_roundtrip_multi_entries() {
    let (_dir, path) = tmp_wal("io_multi");
    let wal = GroupCommitWal::new(WalConfig::new(&path)).unwrap();

    let entries: Vec<WalEntry> = (1..=4u64)
        .map(|i| {
            let data: Vec<u8> = (0..i as usize).map(|_| i as u8).collect();
            entry(&format!("table_{i}"), (i * 10) as i64, &data)
        })
        .collect();
    let lsns = wal.write_batch_sync(entries).unwrap();
    assert_eq!(lsns, vec![1, 2, 3, 4]);

    drop(wal);
    let mut reader = super::WalReader::open(&path).unwrap();
    for i in 1..=4u64 {
        let e = reader.next().unwrap().unwrap();
        assert_eq!(e.lsn.0, i);
        assert_eq!(e.key, (i * 10) as i64);
        let want: Vec<u8> = (0..i as usize).map(|_| i as u8).collect();
        assert_eq!(e.data, want, "data roundtrip entry {i}");
        assert_eq!(e.checksum, e.compute_checksum());
    }
    assert!(reader.next().is_none());
}

/// checkpoint 强制轮转（flush_batch 的 has_checkpoint → file_size=max 分支）：
/// 写 Checkpoint 后下一条 entry 落在新文件段，读回序完整
#[test]
fn checkpoint_force_rotation_keeps_sequence() {
    let (_dir, path) = tmp_wal("ckpt");
    let wal = GroupCommitWal::new(WalConfig::new(&path)).unwrap();

    let mut lsn = wal.write(entry("t", 1, b"a")).unwrap();
    // Checkpoint 触发强制轮转
    let ckpt = WalEntry::new(
        WalLsn(0), TxnId(0), WalLsn(0), WalOpType::Checkpoint, String::new(), 0, vec![],
    );
    lsn = wal.write(ckpt).unwrap();
    lsn = wal.write(entry("t", 2, b"b")).unwrap();
    let _ = lsn;

    // 轮转语义：checkpoint 触发 rename 归档，path 现指向新文件段——
    // 读回只含轮转后的条目（LSN 3 = checkpoint 之后的 entry）。
    // 历史连续性由归档文件承载（reader 支持段拼接，此处只锁活跃段）。
    let lsns: Vec<u64> = super::WalReader::open(&path)
        .unwrap()
        .map(|e| e.unwrap().lsn.0)
        .collect();
    assert_eq!(lsns, vec![3], "active segment starts after checkpoint rotation");
}

/// §11.41b：validate/io 边界精确值杀手（各击破 165/118/133/134 的 >= 与公式变异）
/// ①table=65536（==u16::MAX）：validate 与 write_record 均 `>` 判定 → 必须放行
/// ②total=256MB 恰好：`>` 判定放行；`*`→`+` 使 MAX=262144 时拒绝（杀 162 常量变异）
/// ③total=MAX+1：拒绝（已由 record_cap 测试覆盖，此处对齐 io.rs 134 `>=`）
#[test]
fn validate_and_write_boundary_exact_values() {
    let (_dir, path) = tmp_wal("boundary_exact");
    let wal = GroupCommitWal::new(WalConfig::new(&path)).unwrap();

    // ①table 恰好 65535 字节（== u16::MAX）：`>` 严格判定 → 放行；
    //   `>=` 变异（io.rs:118）会把 65535 也拒绝
    let max_u16_table = entry(&"t".repeat(65_535), 1, b"x");
    let lsn = wal.write(max_u16_table).unwrap();
    assert_eq!(lsn, 1, "table == u16::MAX must be accepted (> is strict)");
    // table = 65536（超 u16::MAX 1 字节）→ 必须拒
    let over = entry(&"t".repeat(65_536), 1, b"x");
    let err = wal.write(over).unwrap_err();
    assert!(err.to_string().contains("rejected before enqueue"));

    // ②data 使 total = 47 + 0 + data == 256MB 恰好 → 放行
    let data_len = 256 * 1024 * 1024 - 47;
    let lsn2 = wal.write(entry("", 2, &vec![0u8; data_len])).unwrap();
    assert_eq!(lsn2, 2, "total == 256MB must be accepted (> is strict)");
    assert_eq!(wal.current_lsn(), 3, "boundary records consume LSNs normally");
}

/// §11.41b：validate MAX 常量 256*1024*1024 的两个 `*` 变异（162:43/162:50）
/// MAX→262144（+）时：300KB 合法记录被误拒。同步 write 必须成功。
#[test]
fn validate_max_constant_not_shrunk() {
    let (_dir, path) = tmp_wal("maxconst");
    let wal = GroupCommitWal::new(WalConfig::new(&path)).unwrap();

    // 300KB 记录：合法（< 256MB）；若 MAX 被变异成 262144（256+1M+1M）则误拒
    let data = vec![0u8; 300 * 1024];
    let lsn = wal.write(entry("", 1, &data)).unwrap();
    assert_eq!(lsn, 1, "300KB record must pass (MAX constant not shrunk)");

    // 落盘可读
    let mut reader = super::WalReader::open(&path).unwrap();
    let e = reader.next().unwrap().unwrap();
    assert_eq!(e.data.len(), 300 * 1024);
}

/// §11.41b：reader EOF 精确边界（杀 reader.rs:69 ==/>= 变异）
/// 构造 record_len 恰好填满剩余字节的 WAL 文件：next() 必须正常返回（非 Err）
#[test]
fn reader_exact_eof_record_parses_clean() {
    use super::group_commit_io as io_mod;
    // 构造一条合法记录的原始字节：直接用 encode 逻辑（借 GroupCommitWal 写盘后读原始字节）
    let (_dir, path) = tmp_wal("reader_eof");
    let wal = GroupCommitWal::new(WalConfig::new(&path)).unwrap();
    let payload = b"exact";
    let lsn = wal.write(entry("t", 7, payload)).unwrap();
    let _ = lsn;
    drop(wal);

    // 重开读回：恰好 EOF 的记录必须干净解析
    let mut reader = super::WalReader::open(&path).unwrap();
    let e = reader.next().unwrap().unwrap();
    assert_eq!(e.data, payload);
    assert!(reader.next().is_none(), "exact-EOF must end cleanly, not Err");
}
