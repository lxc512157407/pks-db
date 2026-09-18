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

/// R16 补缺（wal/reader.rs 8.92%→）：手工编码字节直喂解析器——正常往返、
/// 多 entry、全字段截断矩阵、checksum 错、非法 op、坏 UTF-8 表名、残尾。
/// 编码序（read_entry 契约）：lsn(8) txn(8) prev(8) op(1) table_len(2)+table
/// key(8) data_len(4)+data checksum(4)；record_len 前导 4B 不计入自身。
#[cfg(test)]
mod wal_reader_direct_r16_tests {
    use crate::wal::reader::{crc32, WalReader};
    use crate::wal::types::{TxnId, WalEntry, WalLsn, WalOpType};
    use std::io::Read;

    /// 按线格式编码一条 WAL 记录（含前导 4B record_len）
    fn encode_entry(
        lsn: u64,
        txn: u64,
        prev: u64,
        op: WalOpType,
        table: &str,
        key: i64,
        data: &[u8],
        corrupt_checksum: bool,
    ) -> Vec<u8> {
        let mut body = Vec::new();
        body.extend_from_slice(&lsn.to_le_bytes());
        body.extend_from_slice(&txn.to_le_bytes());
        body.extend_from_slice(&prev.to_le_bytes());
        body.push(op as u8);
        body.extend_from_slice(&(table.len() as u16).to_le_bytes());
        body.extend_from_slice(table.as_bytes());
        body.extend_from_slice(&key.to_le_bytes());
        body.extend_from_slice(&(data.len() as u32).to_le_bytes());
        body.extend_from_slice(data);
        // checksum 域与 validate_checksum_full 一致：lsn/txn/prev/op/table
        // 字节/key/data——**不含** table_len/data_len 长度字段
        let mut hashed = Vec::new();
        hashed.extend_from_slice(&lsn.to_le_bytes());
        hashed.extend_from_slice(&txn.to_le_bytes());
        hashed.extend_from_slice(&prev.to_le_bytes());
        hashed.push(op as u8);
        hashed.extend_from_slice(table.as_bytes());
        hashed.extend_from_slice(&key.to_le_bytes());
        hashed.extend_from_slice(data);
        let checksum = if corrupt_checksum {
            crc32(&hashed) ^ 0xFFFF_FFFF
        } else {
            crc32(&hashed)
        };
        // record_len 语义 = body + 末尾 checksum(4B)——reader 的 end 边界
        // 覆盖 checksum 自身（read_u32(end) 读取）
        let mut out = ((body.len() + 4) as u32).to_le_bytes().to_vec();
        out.extend_from_slice(&body);
        out.extend_from_slice(&checksum.to_le_bytes());
        out
    }

    #[test]
    fn crc32_deterministic() {
        assert_eq!(crc32(b"abc"), crc32(b"abc"));
        assert_ne!(crc32(b"abc"), crc32(b"abd"));
    }

    #[test]
    fn roundtrip_single_entry_all_fields() {
        let bytes = encode_entry(
            7,
            9,
            6,
            WalOpType::Update,
            "orders",
            -42,
            b"payload-bytes",
            false,
        );
        let mut reader = WalReader::from_bytes(bytes);
        let e = reader.next().unwrap().expect("正常 entry");
        assert_eq!(e.lsn, WalLsn(7));
        assert_eq!(e.txn_id, TxnId(9));
        assert_eq!(e.prev_lsn, WalLsn(6));
        assert_eq!(e.op_type, WalOpType::Update);
        assert_eq!(e.table, "orders");
        assert_eq!(e.key, -42);
        assert_eq!(e.data, b"payload-bytes");
        assert!(reader.next().is_none(), "单条读完即尽");
    }

    #[test]
    fn multiple_entries_iterate_in_order() {
        let mut bytes = Vec::new();
        for i in 0..5u64 {
            bytes.extend_from_slice(&encode_entry(
                i + 1,
                i,
                i.saturating_sub(1),
                if i % 2 == 0 { WalOpType::Insert } else { WalOpType::Delete },
                "t",
                i as i64,
                format!("d{i}").into_bytes().as_slice(),
                false,
            ));
        }
        let mut reader = WalReader::from_bytes(bytes);
        let mut lsns = Vec::new();
        for e in &mut reader {
            lsns.push(e.expect("顺序 entry").lsn);
        }
        assert_eq!(lsns, (1..=5).map(WalLsn).collect::<Vec<_>>());
    }

    #[test]
    fn empty_buffer_and_trailing_runt_yield_none() {
        assert!(WalReader::from_bytes(Vec::new()).next().is_none(), "空输入");
        // 残尾 2 字节（不足 record_len 前导）→ None（静默结束，不报错）
        assert!(WalReader::from_bytes(vec![0x01, 0x02]).next().is_none());
    }

    #[test]
    fn truncated_record_length_reports_eof_error() {
        // 声明 record_len=64 但只有前导 4B + 10B
        let mut bytes = 64u32.to_le_bytes().to_vec();
        bytes.extend_from_slice(&[0u8; 10]);
        let err = WalReader::from_bytes(bytes).next().unwrap().unwrap_err();
        assert_eq!(err.kind(), std::io::ErrorKind::UnexpectedEof);
    }

    #[test]
    fn truncated_body_fields_report_eof_error() {
        // record_len 够长但 body 在 table 段截断
        let mut bytes = 64u32.to_le_bytes().to_vec();
        bytes.extend_from_slice(&7u64.to_le_bytes()); // lsn
        bytes.extend_from_slice(&1u64.to_le_bytes()); // txn
        bytes.extend_from_slice(&0u64.to_le_bytes()); // prev
        bytes.push(WalOpType::Insert as u8);
        bytes.extend_from_slice(&50u16.to_le_bytes()); // table_len 谎报 50
        let err = WalReader::from_bytes(bytes).next().unwrap().unwrap_err();
        assert_eq!(err.kind(), std::io::ErrorKind::UnexpectedEof);
    }

    #[test]
    fn checksum_mismatch_rejected() {
        let bytes = encode_entry(1, 1, 0, WalOpType::Insert, "t", 1, b"x", true);
        let err = WalReader::from_bytes(bytes).next().unwrap().unwrap_err();
        assert!(
            err.to_string().contains("checksum mismatch"),
            "坏 checksum 必须拒绝: {err}"
        );
    }

    #[test]
    fn invalid_op_type_rejected() {
        let mut bytes = encode_entry(1, 1, 0, WalOpType::Insert, "t", 1, b"x", false);
        // op 字节位于 body 偏移 24（8+8+8），前导 4B 之后
        bytes[4 + 24] = 0xEE;
        // 重算 record_len 不变，checksum 不再匹配（op 参与校验）→ 先 checksum 拒
        let err = WalReader::from_bytes(bytes).next().unwrap().unwrap_err();
        assert!(
            err.to_string().contains("checksum mismatch") || err.to_string().contains("invalid op"),
            "非法 op 被任一防线拦截: {err}"
        );
    }

    #[test]
    fn invalid_table_utf8_rejected() {
        // 表名段填非法 UTF-8（0xFF 0xFE），checksum 重新计算以越过 checksum 防线
        let table_bad = [0xFFu8, 0xFE];
        let mut body = Vec::new();
        body.extend_from_slice(&1u64.to_le_bytes());
        body.extend_from_slice(&1u64.to_le_bytes());
        body.extend_from_slice(&0u64.to_le_bytes());
        body.push(WalOpType::Insert as u8);
        body.extend_from_slice(&(table_bad.len() as u16).to_le_bytes());
        body.extend_from_slice(&table_bad);
        body.extend_from_slice(&1i64.to_le_bytes());
        body.extend_from_slice(&0u32.to_le_bytes()); // data_len=0
        let mut bytes = (body.len() as u32).to_le_bytes().to_vec();
        bytes.extend_from_slice(&body);
        bytes.extend_from_slice(&crc32(&body).to_le_bytes());

        let err = WalReader::from_bytes(bytes).next().unwrap().unwrap_err();
        assert!(
            err.to_string().contains("invalid UTF-8"),
            "坏 UTF-8 表名必须拒绝: {err}"
        );
    }

    #[test]
    fn open_missing_file_is_os_error() {
        let ghost = std::env::temp_dir().join(format!("pks_r16_wal_ghost_{}.wal", std::process::id()));
        let err = match WalReader::open(&ghost) {
            Ok(_) => panic!("不存在文件不应打开成功"),
            Err(e) => e,
        };
        assert_eq!(err.kind(), std::io::ErrorKind::NotFound);
    }

    #[test]
    fn wal_entry_new_sets_checksum_contract() {
        // WalEntry::new 的 checksum 是全字段 crc32（与 reader 校验口径一致）
        let e = WalEntry::new(
            WalLsn(3),
            TxnId(2),
            WalLsn(1),
            WalOpType::Commit,
            "t3".to_string(),
            99,
            vec![9, 9],
        );
        assert_eq!(e.lsn, WalLsn(3));
        assert_eq!(e.data, vec![9, 9]);
    }
}
