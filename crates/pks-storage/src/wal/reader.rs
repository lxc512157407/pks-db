use std::io;

use super::types::{TxnId, WalEntry, WalLsn, WalOpType};

/// CRC32 校验（STORAGE-011 修复：改用 crc32fast crate，替代手写逐字节实现）
pub fn crc32(data: &[u8]) -> u32 {
    crc32fast::hash(data)
}

/// WAL 读取器（用于恢复）
pub struct WalReader {
    data: Vec<u8>,
    pos: usize,
}

impl WalReader {
    /// 从文件读取 WAL
    pub fn open(path: &std::path::Path) -> io::Result<Self> {
        let data = std::fs::read(path)?;
        Ok(Self { data, pos: 0 })
    }

    /// 从内存读取 WAL
    pub fn from_bytes(data: Vec<u8>) -> Self {
        Self { data, pos: 0 }
    }
}

impl Iterator for WalReader {
    type Item = io::Result<WalEntry>;

    fn next(&mut self) -> Option<Self::Item> {
        if self.pos + 4 > self.data.len() {
            return None;
        }
        let record_len = match self.read_record_len() {
            Ok(len) => len,
            Err(e) => return Some(Err(e)),
        };
        let end = self.pos + record_len;
        let result = self.read_entry(end);
        if result.is_err() {
            self.pos = end.min(self.data.len());
        }
        Some(result)
    }
}

impl WalReader {
    fn invalid_data(msg: &str) -> io::Error {
        io::Error::new(io::ErrorKind::InvalidData, msg)
    }

    fn unexpected_eof(msg: &str) -> io::Error {
        io::Error::new(io::ErrorKind::UnexpectedEof, msg)
    }

    fn ensure_remaining(&self, end: usize, len: usize, msg: &str) -> io::Result<()> {
        if self.pos.checked_add(len).is_some_and(|next| next <= end) {
            Ok(())
        } else {
            Err(Self::unexpected_eof(msg))
        }
    }

    /// 读取记录长度并推进位置
    fn read_record_len(&mut self) -> io::Result<usize> {
        let end = self.pos + 4;
        if end > self.data.len() {
            return Err(Self::unexpected_eof("WAL record length truncated"));
        }
        let record_len = u32::from_le_bytes([
            self.data[self.pos],
            self.data[self.pos + 1],
            self.data[self.pos + 2],
            self.data[self.pos + 3],
        ]) as usize;
        self.pos = end;
        // 上帝视角复核：CR-#8 读侧原想加"对称防御"，实际上本检查早已存在
        // （pos+record_len 对账文件剩余长度），此前提交的版本只是重复注释、
        // 零行为变更——读侧真正的分配防线是 read_data 的 ensure_remaining
        // （end 边界内精确分配）。此注释仅澄清，勿再叠加"伪修复"。
        if self.pos + record_len > self.data.len() {
            return Err(Self::unexpected_eof("WAL record truncated"));
        }
        Ok(record_len)
    }

    fn read_entry(&mut self, end: usize) -> io::Result<WalEntry> {
        let lsn = self.read_u64(end)?;
        // ARIES: 读取新增的事务字段
        let txn_id = self.read_u64(end)?;
        let prev_lsn = self.read_u64(end)?;
        let op = self.read_op(end)?;
        let table = self.read_table_string(end)?;
        let key = self.read_i64(end)?;
        let entry_data = self.read_data(end)?;
        let checksum = self.read_u32(end)?;
        // 使用与 writer 相同的 checksum 计算方式（覆盖所有字段）
        self.validate_checksum_full(
            lsn,
            txn_id,
            prev_lsn,
            op,
            &table,
            key,
            &entry_data,
            checksum,
        )?;
        self.pos = end;
        Ok(WalEntry {
            lsn: WalLsn(lsn),
            txn_id: TxnId(txn_id),
            prev_lsn: WalLsn(prev_lsn),
            op_type: op,
            table,
            key,
            data: entry_data,
            checksum,
        })
    }

    /// 验证校验和（ARIES: 使用 crc32fast 覆盖所有字段，与 writer 一致）
    #[allow(clippy::too_many_arguments)]
    fn validate_checksum_full(
        &self,
        lsn: u64,
        txn_id: u64,
        prev_lsn: u64,
        op_type: WalOpType,
        table: &str,
        key: i64,
        data: &[u8],
        checksum: u32,
    ) -> io::Result<()> {
        let mut hasher = crc32fast::Hasher::new();
        hasher.update(&lsn.to_le_bytes());
        hasher.update(&txn_id.to_le_bytes());
        hasher.update(&prev_lsn.to_le_bytes());
        hasher.update(&[op_type as u8]);
        hasher.update(table.as_bytes());
        hasher.update(&key.to_le_bytes());
        hasher.update(data);
        let computed = hasher.finalize();
        if computed == checksum {
            Ok(())
        } else {
            Err(Self::invalid_data("WAL checksum mismatch"))
        }
    }

    fn read_op(&mut self, end: usize) -> io::Result<WalOpType> {
        self.ensure_remaining(end, 1, "WAL op type truncated")?;
        let op = WalOpType::from_u8(self.data[self.pos])
            .ok_or_else(|| Self::invalid_data("invalid op type"))?;
        self.pos += 1;
        Ok(op)
    }

    /// 读取 8 字节小端数据并推进位置
    fn read_le_u64_bytes(&mut self, end: usize, field_name: &str) -> io::Result<[u8; 8]> {
        self.ensure_remaining(end, 8, &format!("WAL {} field truncated", field_name))?;
        // BugHunt-R2 FIX (BUG-20): ensure_remaining 已检查，但仍使用安全版本避免不可控 panic
        let bytes: [u8; 8] = self.data[self.pos..self.pos + 8]
            .try_into()
            .unwrap_or([0u8; 8]);
        self.pos += 8;
        Ok(bytes)
    }

    /// 读取 u64 并推进位置
    fn read_u64(&mut self, end: usize) -> io::Result<u64> {
        Ok(u64::from_le_bytes(self.read_le_u64_bytes(end, "u64")?))
    }

    /// 读取 i64 并推进位置
    fn read_i64(&mut self, end: usize) -> io::Result<i64> {
        Ok(i64::from_le_bytes(self.read_le_u64_bytes(end, "i64")?))
    }

    /// 读取 u32 并推进位置
    fn read_u32(&mut self, end: usize) -> io::Result<u32> {
        self.ensure_remaining(end, 4, "WAL u32 field truncated")?;
        let val = u32::from_le_bytes([
            self.data[self.pos],
            self.data[self.pos + 1],
            self.data[self.pos + 2],
            self.data[self.pos + 3],
        ]);
        self.pos += 4;
        Ok(val)
    }

    /// 读取 table 字符串并推进位置
    fn read_table_string(&mut self, end: usize) -> io::Result<String> {
        self.ensure_remaining(end, 2, "WAL table length truncated")?;
        let table_len = u16::from_le_bytes([self.data[self.pos], self.data[self.pos + 1]]) as usize;
        self.pos += 2;
        self.ensure_remaining(end, table_len, "WAL table string truncated")?;
        let table = std::str::from_utf8(&self.data[self.pos..self.pos + table_len])
            .map_err(|e| Self::invalid_data(&format!("WAL table string invalid UTF-8: {e}")))?
            .to_string();
        self.pos += table_len;
        Ok(table)
    }

    /// 读取 data 字段并推进位置
    fn read_data(&mut self, end: usize) -> io::Result<Vec<u8>> {
        let data_len = self.read_u32(end)? as usize;
        self.ensure_remaining(end, data_len, "WAL data field truncated")?;
        let data = self.data[self.pos..self.pos + data_len].to_vec();
        self.pos += data_len;
        Ok(data)
    }
}
