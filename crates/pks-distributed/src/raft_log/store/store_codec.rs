use super::*;
impl RaftLogStore {
    /// 编码一条 RaftLogEntry 到 buffer
    ///
    /// 格式：[index: u64] [term: u64] [entry_len: u32] [WalEntry 数据]
    ///
    /// CR-2026-09-08-P2：超限条目返回 Err 拒绝落盘（读侧 read_all_entries 同口径检查）。
    pub(crate) fn encode_entry(buf: &mut Vec<u8>, entry: &RaftLogEntry) -> io::Result<()> {
        // 先序列化 WalEntry 到临时 buffer（需要计算长度）
        let mut wal_buf = Vec::new();
        Self::encode_wal_entry(&mut wal_buf, &entry.wal_entry);

        if wal_buf.len() > MAX_ENTRY_LEN {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                pks_common::i18n::msg(
                    "raft_log entry exceeds 256MB cap ({0} bytes), refusing to write",
                    &[&wal_buf.len().to_string()],
                ),
            ));
        }

        // membership 序列化（追加到 wal_buf 后面，向后兼容：旧 reader 读到 entry_len 为止）
        let mut membership_buf = Vec::new();
        if let Some(ref mc) = entry.membership {
            membership_buf.push(1u8); // flag: 1 = present
            // kind: 1=AddNode, 2=RemoveNode
            membership_buf.push(match mc.kind {
                crate::distributed::membership::MembershipChangeKind::AddNode => 1u8,
                crate::distributed::membership::MembershipChangeKind::RemoveNode => 2u8,
            });
            // node.id.0 (u64)
            membership_buf.extend_from_slice(&mc.node.id.0.to_le_bytes());
            // node.rpc_addr: IpAddr（1 byte tag + 载荷）+ port
            match mc.node.rpc_addr.ip() {
                std::net::IpAddr::V4(v4) => {
                    membership_buf.push(4u8);
                    membership_buf.extend_from_slice(&v4.octets());
                }
                std::net::IpAddr::V6(v6) => {
                    membership_buf.push(6u8);
                    membership_buf.extend_from_slice(&v6.octets());
                }
            }
            let port_u16 = mc.node.rpc_addr.port();
            membership_buf.extend_from_slice(&port_u16.to_le_bytes());
        } else {
            membership_buf.push(0u8); // flag: 0 = absent
        }

        let total_len = wal_buf.len() + membership_buf.len();

        // 写入 header
        buf.extend_from_slice(&entry.index.to_le_bytes());
        buf.extend_from_slice(&entry.term.to_le_bytes());
        buf.extend_from_slice(&(total_len as u32).to_le_bytes());
        buf.extend_from_slice(&wal_buf);
        buf.extend_from_slice(&membership_buf);
        Ok(())
    }

    /// 序列化 WalEntry
    pub(crate) fn encode_wal_entry(buf: &mut Vec<u8>, entry: &WalEntry) {
        buf.extend_from_slice(&entry.lsn.0.to_le_bytes());
        buf.extend_from_slice(&entry.txn_id.0.to_le_bytes());
        buf.extend_from_slice(&entry.prev_lsn.0.to_le_bytes());
        buf.push(entry.op_type as u8);

        let table_bytes = entry.table.as_bytes();
        buf.extend_from_slice(&(table_bytes.len() as u32).to_le_bytes());
        buf.extend_from_slice(table_bytes);
        buf.extend_from_slice(&entry.key.to_le_bytes());

        buf.extend_from_slice(&(entry.data.len() as u32).to_le_bytes());
        buf.extend_from_slice(&entry.data);
        buf.extend_from_slice(&entry.checksum.to_le_bytes());
    }

    /// 反序列化一条 WalEntry
    pub(crate) fn decode_wal_entry(data: &[u8]) -> Option<(WalEntry, usize)> {
        if data.len() < 8 + 8 + 8 + 1 + 4 + 8 + 4 + 4 {
            return None;
        }

        let mut pos = 0;
        let lsn = u64::from_le_bytes(data[pos..pos + 8].try_into().ok()?);
        pos += 8;
        let txn_id = u64::from_le_bytes(data[pos..pos + 8].try_into().ok()?);
        pos += 8;
        let prev_lsn = u64::from_le_bytes(data[pos..pos + 8].try_into().ok()?);
        pos += 8;
        let op_type = WalOpType::from_u8(data[pos])?;
        pos += 1;

        let table_len = u32::from_le_bytes(data[pos..pos + 4].try_into().ok()?) as usize;
        pos += 4;
        if pos + table_len > data.len() {
            return None;
        }
        let table = std::str::from_utf8(&data[pos..pos + table_len])
            .ok()?
            .to_string();
        pos += table_len;

        if pos + 8 > data.len() {
            return None;
        }
        let key = i64::from_le_bytes(data[pos..pos + 8].try_into().ok()?);
        pos += 8;

        if pos + 4 > data.len() {
            return None;
        }
        let data_len = u32::from_le_bytes(data[pos..pos + 4].try_into().ok()?) as usize;
        pos += 4;
        if pos + data_len > data.len() {
            return None;
        }
        let payload = data[pos..pos + data_len].to_vec();
        pos += data_len;

        if pos + 4 > data.len() {
            return None;
        }
        let checksum = u32::from_le_bytes(data[pos..pos + 4].try_into().ok()?);
        pos += 4;

        Some((
            WalEntry {
                lsn: WalLsn(lsn),
                txn_id: TxnId(txn_id),
                prev_lsn: WalLsn(prev_lsn),
                op_type,
                table,
                key,
                data: payload,
                checksum,
            },
            pos,
        ))
    }
}
