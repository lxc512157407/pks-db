//! Fuzzy Checkpoint 载荷编解码（W13）
//!
//! 实现成熟度: [Full]
//!
//! 论文支撑：ARIES (Mohan et al., SIGMOD 1992) — Fuzzy Checkpoint。
//! 检查点不暂停并发写入，记录检查点时刻的事务表与脏页表快照，
//! 使 Analysis 阶段可从最后一个检查点开始，避免全日志扫描。
//!
//! 载荷二进制格式（小端，存于 WalEntry::data）：
//!   active_txn_count: u32
//!   repeat active_txn_count:
//!     txn_id: u64, last_lsn: u64
//!   dirty_page_count: u32
//!   repeat dirty_page_count:
//!     table_len: u16, table: UTF-8, key: i64, recovery_lsn: u64

/// 检查点内嵌的活跃事务条目
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CheckpointTxn {
    /// 事务 ID
    pub txn_id: u64,
    /// 该事务在检查点时刻的最后一条日志 LSN（Undo 链起点）
    pub last_lsn: u64,
}

/// 检查点内嵌的脏页条目
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CheckpointDirtyPage {
    /// 表名
    pub table: String,
    /// Key
    pub key: i64,
    /// 该页最早未刷盘修改的 LSN（recovery_lsn，Redo 起点）
    pub recovery_lsn: u64,
}

/// 编码 Fuzzy Checkpoint 载荷
pub fn encode_checkpoint(
    active_txns: &[CheckpointTxn],
    dirty_pages: &[CheckpointDirtyPage],
) -> Vec<u8> {
    let mut buf = Vec::new();
    buf.extend_from_slice(&(active_txns.len() as u32).to_le_bytes());
    for t in active_txns {
        buf.extend_from_slice(&t.txn_id.to_le_bytes());
        buf.extend_from_slice(&t.last_lsn.to_le_bytes());
    }
    buf.extend_from_slice(&(dirty_pages.len() as u32).to_le_bytes());
    for p in dirty_pages {
        let tb = p.table.as_bytes();
        buf.extend_from_slice(&(tb.len() as u16).to_le_bytes());
        buf.extend_from_slice(tb);
        buf.extend_from_slice(&p.key.to_le_bytes());
        buf.extend_from_slice(&p.recovery_lsn.to_le_bytes());
    }
    buf
}

/// 解码 Fuzzy Checkpoint 载荷
///
/// 返回 `None` 表示载荷格式损坏（截断/越界/非法 UTF-8），
/// 调用方应忽略该检查点、回退为全日志 Analysis。
pub fn decode_checkpoint(
    data: &[u8],
) -> Option<(Vec<CheckpointTxn>, Vec<CheckpointDirtyPage>)> {
    let mut r = CpReader { data, pos: 0 };

    let txn_count = r.read_u32()? as usize;
    // 防御性上界：每条活跃事务至少 16 字节，count 不应超过剩余容量
    if txn_count.saturating_mul(16) > r.remaining() {
        return None;
    }
    let mut active_txns = Vec::new();
    for _ in 0..txn_count {
        let txn_id = r.read_u64()?;
        let last_lsn = r.read_u64()?;
        active_txns.push(CheckpointTxn { txn_id, last_lsn });
    }

    let dp_count = r.read_u32()? as usize;
    // 每条脏页至少 2(table_len) + 8(key) + 8(recovery_lsn) = 18 字节
    if dp_count.saturating_mul(18) > r.remaining() {
        return None;
    }
    let mut dirty_pages = Vec::new();
    for _ in 0..dp_count {
        let table = r.read_string()?;
        let key = r.read_i64()?;
        let recovery_lsn = r.read_u64()?;
        dirty_pages.push(CheckpointDirtyPage {
            table,
            key,
            recovery_lsn,
        });
    }

    Some((active_txns, dirty_pages))
}

/// 字节流读取器（带边界检查，越界返回 None 而非 panic）
struct CpReader<'a> {
    data: &'a [u8],
    pos: usize,
}

impl<'a> CpReader<'a> {
    fn remaining(&self) -> usize {
        self.data.len().saturating_sub(self.pos)
    }

    fn read_u32(&mut self) -> Option<u32> {
        if self.pos + 4 > self.data.len() {
            return None;
        }
        let v = u32::from_le_bytes(self.data[self.pos..self.pos + 4].try_into().ok()?);
        self.pos += 4;
        Some(v)
    }

    fn read_u64(&mut self) -> Option<u64> {
        if self.pos + 8 > self.data.len() {
            return None;
        }
        let v = u64::from_le_bytes(self.data[self.pos..self.pos + 8].try_into().ok()?);
        self.pos += 8;
        Some(v)
    }

    fn read_i64(&mut self) -> Option<i64> {
        Some(self.read_u64()? as i64)
    }

    fn read_string(&mut self) -> Option<String> {
        if self.pos + 2 > self.data.len() {
            return None;
        }
        let len =
            u16::from_le_bytes([self.data[self.pos], self.data[self.pos + 1]]) as usize;
        self.pos += 2;
        if self.pos + len > self.data.len() {
            return None;
        }
        let s = std::str::from_utf8(&self.data[self.pos..self.pos + len])
            .ok()?
            .to_string();
        self.pos += len;
        Some(s)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn checkpoint_encode_decode_roundtrip_empty() {
        let data = encode_checkpoint(&[], &[]);
        let (txns, pages) = decode_checkpoint(&data).expect("空载荷应解码成功");
        assert!(txns.is_empty());
        assert!(pages.is_empty());
    }

    #[test]
    fn checkpoint_encode_decode_roundtrip_populated() {
        let txns = vec![
            CheckpointTxn {
                txn_id: 7,
                last_lsn: 42,
            },
            CheckpointTxn {
                txn_id: 100,
                last_lsn: 200,
            },
        ];
        let pages = vec![
            CheckpointDirtyPage {
                table: "users".to_string(),
                key: 1,
                recovery_lsn: 10,
            },
            CheckpointDirtyPage {
                table: "orders".to_string(),
                key: -5,
                recovery_lsn: 30,
            },
        ];
        let data = encode_checkpoint(&txns, &pages);
        let (dt, dp) = decode_checkpoint(&data).expect("应解码成功");
        assert_eq!(dt, txns);
        assert_eq!(dp, pages);
    }

    #[test]
    fn checkpoint_decode_rejects_truncated_payload() {
        // 声明 1 条活跃事务但缺少 16 字节载荷
        let mut bad = Vec::new();
        bad.extend_from_slice(&1u32.to_le_bytes());
        bad.extend_from_slice(&[0u8; 3]); // 仅 3 字节，不足 u64*2
        assert!(decode_checkpoint(&bad).is_none());
    }

    #[test]
    fn checkpoint_decode_rejects_absurd_count() {
        // count = u32::MAX，但剩余字节远不足 → 上界检查拒绝
        let mut bad = Vec::new();
        bad.extend_from_slice(&u32::MAX.to_le_bytes());
        assert!(decode_checkpoint(&bad).is_none());
    }

    #[test]
    fn checkpoint_decode_rejects_invalid_utf8_table() {
        // 手工构造含非 UTF-8 表名的脏页条目 → 解码应失败
        let mut bad = Vec::new();
        bad.extend_from_slice(&0u32.to_le_bytes()); // 0 active txns
        bad.extend_from_slice(&1u32.to_le_bytes()); // 1 dirty page
        bad.extend_from_slice(&2u16.to_le_bytes()); // table_len = 2
        bad.extend_from_slice(&[0xFF, 0xFE]); // 非 UTF-8
        bad.extend_from_slice(&0i64.to_le_bytes());
        bad.extend_from_slice(&0u64.to_le_bytes());
        assert!(decode_checkpoint(&bad).is_none());
    }
}
