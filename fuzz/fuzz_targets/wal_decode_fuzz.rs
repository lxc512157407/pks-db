//! Fuzz target: WAL 二进制格式解码
//!
//! 模糊测试 `WalReader::from_bytes` 的解码路径。
//! 目标：发现 malformed WAL 帧导致的 panic / OOB / 无限循环。
//!
//! 往返不变式（语义正确性，非仅不崩）：
//! 1. 任意 entry 编码后必须能无损解码：decode(encode(e)) == e
//!    （frame 格式以 group_commit_io::write_record 为准，此处独立按同一帧布局编码）
//! 2. 解析成功的 entry 的 checksum 必须等于重算值（CRC 覆盖全部字段），
//!    即 reader 的 checksum 校验与 writer 的 compute_checksum 互为逆运算。
//!
//! 运行（需 libFuzzer + nightly）：
//!   cargo +nightly fuzz run wal_decode_fuzz -- -runs=10000

#![no_main]

use libfuzzer_sys::fuzz_target;
use pks_common::wal::{TxnId, WalEntry, WalLsn, WalOpType};
use pks_storage::wal::reader::WalReader;

/// 按生产 write_record 同源帧布局编码一条记录：
///   record_len(u32 LE) + lsn(8) + txn_id(8) + prev_lsn(8) + op_type(1)
///   + table_len(u16) + table + key(8) + data_len(u32) + data + crc(u32)
fn encode_record(entry: &WalEntry) -> Vec<u8> {
    let tb = entry.table.as_bytes();
    let total_len = 8usize + 8 + 8 + 1 + 2 + tb.len() + 8 + 4 + entry.data.len() + 4;
    let mut buf = Vec::with_capacity(total_len + 4);
    buf.extend_from_slice(&(total_len as u32).to_le_bytes());
    buf.extend_from_slice(&entry.lsn.0.to_le_bytes());
    buf.extend_from_slice(&entry.txn_id.0.to_le_bytes());
    buf.extend_from_slice(&entry.prev_lsn.0.to_le_bytes());
    buf.push(entry.op_type as u8);
    buf.extend_from_slice(&(tb.len() as u16).to_le_bytes());
    buf.extend_from_slice(tb);
    buf.extend_from_slice(&entry.key.to_le_bytes());
    buf.extend_from_slice(&(entry.data.len() as u32).to_le_bytes());
    buf.extend_from_slice(&entry.data);
    buf.extend_from_slice(&entry.checksum.to_le_bytes());
    buf
}

fuzz_target!(|data: &[u8]| {
    // ── Part 1: malformed 输入必须不 panic（原不变式保留）──
    // 每条 entry 要么成功解析，要么返回 Err，不能 panic。
    for entry in WalReader::from_bytes(data.to_vec()) {
        match entry {
            Ok(_) => {}
            Err(_) => {}
        }
    }

    // ── Part 2: 往返不变式——合法编码必可无损解码 ──
    // 用 fuzz 输入做种子构造合法 entry，encode 后 decode，逐字段相等。
    if data.len() >= 2 {
        let op_byte = data[0] % 5; // 映射到 5 个代表性 op（含事务型）
        let op_type = match op_byte {
            0 => WalOpType::Begin,
            1 => WalOpType::Insert,
            2 => WalOpType::Update,
            3 => WalOpType::Delete,
            _ => WalOpType::Commit,
        };
        let table = String::from_utf8_lossy(&data[1..]).to_string();
        let key = i64::from_le_bytes(
            data.iter()
                .take(8)
                .copied()
                .chain([0u8; 8])
                .collect::<Vec<_>>()[..8]
                .try_into()
                .unwrap(),
        );
        let entry = WalEntry::new(
            WalLsn(42),
            TxnId(7),
            WalLsn(0),
            op_type,
            table,
            key,
            data.to_vec(),
        );

        // 不变式 A：checksum 自洽——compute_checksum 与 reader 校验同源
        let recomputed = entry.compute_checksum();
        assert_eq!(
            recomputed, entry.checksum,
            "compute_checksum 非确定性或覆盖字段不一致"
        );

        let encoded = encode_record(&entry);
        let mut decoded: Vec<WalEntry> = Vec::new();
        for item in WalReader::from_bytes(encoded.clone()) {
            decoded.push(item.expect("writer 生成的合法帧不得解析失败"));
        }

        // 不变式 B：恰好一条、且逐字段无损往返
        assert_eq!(
            decoded.len(),
            1,
            "单条编码帧应恰好解出 1 条 entry，实得 {}",
            decoded.len()
        );
        let d = &decoded[0];
        assert_eq!(d.lsn.0, entry.lsn.0, "lsn 往返不一致");
        assert_eq!(d.txn_id.0, entry.txn_id.0, "txn_id 往返不一致");
        assert_eq!(d.prev_lsn.0, entry.prev_lsn.0, "prev_lsn 往返不一致");
        assert_eq!(d.op_type as u8, entry.op_type as u8, "op_type 往返不一致");
        assert_eq!(d.table, entry.table, "table 往返不一致");
        assert_eq!(d.key, entry.key, "key 往返不一致");
        assert_eq!(d.data, entry.data, "data 往返不一致");
        assert_eq!(d.checksum, entry.checksum, "checksum 往返不一致");
    }
});
