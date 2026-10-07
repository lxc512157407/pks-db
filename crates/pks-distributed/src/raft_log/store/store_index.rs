use super::*;
impl RaftLogStore {
    /// 已 fsync 到的最后 index
    pub fn synced_index(&self) -> u64 {
        self.synced_index.load(Ordering::SeqCst)
    }

    /// 🟠-3: 查询指定 index 的 term（Follower prevLogTerm 一致性检查用）。
    /// 返回 None 表示该 index 不存在于本地日志中。
    pub fn term_for_index(&self, index: u64) -> Option<u64> {
        // P1-2: index 在快照边界内 → 返回快照 term
        let last_inc = self.last_included_index.load(Ordering::Relaxed);
        if index <= last_inc && last_inc > 0 {
            return Some(self.last_included_term.load(Ordering::Relaxed));
        }
        self.term_for_index.lock().get(&index).copied()
    }

    /// P1-2: 获取快照包含的最后一条日志 index（0 = 无快照）
    pub fn last_included_index(&self) -> u64 {
        self.last_included_index.load(Ordering::Relaxed)
    }

    /// P1-2: 设置快照边界（create_snapshot 截断后 / handle_install_snapshot 恢复后调用）
    pub fn set_last_included(&self, index: u64, term: u64) {
        self.last_included_index.store(index, Ordering::Relaxed);
        self.last_included_term.store(term, Ordering::Relaxed);
        // 🟠-17.7: 持久化到 raft_snapshot_meta.dat（16 字节小端: index + term）
        if let Err(e) = Self::write_snapshot_meta(&self.dir, index, term) {
            tracing::error!(error = %e, "failed to persist raft_snapshot_meta.dat; snapshot boundary may be lost on restart");
        }
    }

    /// 🟠-17.7: 持久化快照边界到 `raft_snapshot_meta.dat`（原子写 + fsync）
    pub(crate) fn write_snapshot_meta(dir: &Path, index: u64, term: u64) -> io::Result<()> {
        use crate::storage::io_util;
        let path = dir.join("raft_snapshot_meta.dat");
        let mut buf = [0u8; 16];
        buf[..8].copy_from_slice(&index.to_le_bytes());
        buf[8..].copy_from_slice(&term.to_le_bytes());
        io_util::pks_atomic_write(&path, &buf)
    }

    /// 🟠-17.7: 从 `raft_snapshot_meta.dat` 读回快照边界
    pub(crate) fn read_snapshot_meta(dir: &Path) -> io::Result<(u64, u64)> {
        let path = dir.join("raft_snapshot_meta.dat");
        let mut file = std::fs::OpenOptions::new().read(true).open(&path)?;
        let mut buf = [0u8; 16];
        use std::io::Read;
        file.read_exact(&mut buf)?;
        let index = u64::from_le_bytes(buf[..8].try_into().expect("8 字节定长切片转 u64 静态安全"));
        let term = u64::from_le_bytes(buf[8..].try_into().expect("8 字节定长切片转 u64 静态安全"));
        Ok((index, term))
    }

    /// 当前下一条 index
    pub fn next_index(&self) -> u64 {
        self.next_index
    }

    /// 读取所有已持久化的 RaftLogEntry（用于崩溃恢复）
    ///
    /// 返回按 index 排序的完整日志条目列表。
    pub fn recover_all_entries(&self) -> io::Result<Vec<RaftLogEntry>> {
        Self::read_all_entries(&self.path)
    }

    /// 读取从指定 index 开始的日志条目（用于 Follower 追赶）
    pub fn recover_entries_from(&self, from_index: u64) -> io::Result<Vec<RaftLogEntry>> {
        let all = Self::read_all_entries(&self.path)?;
        Ok(all.into_iter().filter(|e| e.index >= from_index).collect())
    }

    /// 读取文件中所有完整日志条目
    pub(crate) fn read_all_entries(path: &Path) -> io::Result<Vec<RaftLogEntry>> {
        let mut entries = Vec::new();

        if !path.exists() {
            return Ok(entries);
        }

        let mut file = File::open(path)?;
        let mut header = [0u8; 20]; // index(8) + term(8) + entry_len(4)

        loop {
            match file.read_exact(&mut header) {
                Ok(()) => {
                    let index = u64::from_le_bytes(header[0..8].try_into().expect("8 字节定长切片转 u64 静态安全"));
                    let term = u64::from_le_bytes(header[8..16].try_into().expect("8 字节定长切片转 u64 静态安全"));
                    let entry_len = u32::from_le_bytes(header[16..20].try_into().expect("4 字节定长切片转 u32 静态安全")) as usize;

                    // CR-2026-09-08-P2：损坏/被篡改文件可声称 entry_len 高达 4GB，
                    // 直接按声称长度分配内存会造成 DOS——超限即判文件损坏，报错拒绝
                    // （与写侧 encode_entry 同口径）。
                    if entry_len > MAX_ENTRY_LEN {
                        return Err(io::Error::new(
                            io::ErrorKind::InvalidData,
                            pks_common::i18n::msg(
                                "raft_log entry_len exceeds 256MB cap ({0} bytes); log file appears corrupt",
                                &[&entry_len.to_string()],
                            ),
                        ));
                    }

                    let mut wal_data = vec![0u8; entry_len];
                    file.read_exact(&mut wal_data)?;

                    let (wal_entry, wal_consumed) = Self::decode_wal_entry(&wal_data).ok_or_else(|| {
                        io::Error::new(
                            io::ErrorKind::InvalidData,
                            pks_common::i18n::msg("WalEntry deserialization failed", &[]),
                        )
                    })?;

                    // membership 反序列化（向后兼容：旧条目没有额外字节）
                    let membership = if wal_data.len() > wal_consumed {
                        let mut pos = wal_consumed;
                        let flag = wal_data[pos]; pos += 1;
                        if flag == 1 {
                            let kind_byte = wal_data[pos]; pos += 1;
                            let kind = if kind_byte == 1 {
                                crate::distributed::membership::MembershipChangeKind::AddNode
                            } else {
                                crate::distributed::membership::MembershipChangeKind::RemoveNode
                            };
                            let id_u64 = u64::from_le_bytes(wal_data[pos..pos+8].try_into().unwrap()); pos += 8;
                            let ip_tag = wal_data[pos]; pos += 1;
                            let ip = match ip_tag {
                                4u8 => {
                                    let o: [u8; 4] = wal_data[pos..pos+4].try_into().unwrap(); pos += 4;
                                    std::net::IpAddr::V4(std::net::Ipv4Addr::from(o))
                                }
                                _ => {
                                    let o: [u8; 16] = wal_data[pos..pos+16].try_into().unwrap(); pos += 16;
                                    std::net::IpAddr::V6(std::net::Ipv6Addr::from(o))
                                }
                            };
                            let port_u16 = u16::from_le_bytes(wal_data[pos..pos+2].try_into().unwrap()); pos += 2;
                            let rpc_addr = std::net::SocketAddr::new(ip, port_u16);
                            Some(crate::distributed::membership::MembershipChange {
                                kind,
                                node: crate::distributed::types::NodeAddr {
                                    id: crate::distributed::types::NodeId(id_u64),
                                    rpc_addr,
                                    internal_addr: None,
                                    rack_id: None,
                                },
                            })
                        } else {
                            None
                        }
                    } else {
                        None
                    };

                    entries.push(RaftLogEntry {
                        term,
                        index,
                        // shard 归属由持有方（coordinator 恢复路径）按自身 shard 打标，
                        // 日志文件本身按 shard 分文件存储、不冗余该字段。
                        shard_id: 0,
                        wal_entry,
                        membership,
                    });
                }
                Err(e) if e.kind() == io::ErrorKind::UnexpectedEof => break,
                Err(e) => return Err(e),
            }
        }

        entries.sort_by_key(|e| e.index);
        Ok(entries)
    }

    /// 读取已有日志文件（仅返回 index → (term) 映射，用于初始化 next_index）
    pub(crate) fn read_existing(path: &Path) -> io::Result<(u64, HashMap<u64, u64>)> {
        let mut existing = HashMap::new();
        let mut max_idx = 0u64;

        if path.exists() {
            let entries = Self::read_all_entries(path)?;
            for entry in entries {
                if entry.index > max_idx {
                    max_idx = entry.index;
                }
                existing.insert(entry.index, entry.term);
            }
        }

        Ok((max_idx + 1, existing))
    }

    /// 截断（删除 index 及之后的所有条目）
    ///
    /// 实现策略：读取保留的条目 → 重写文件。
    pub fn truncate(&mut self, from_index: u64) -> io::Result<()> {
        // 1. flush 当前缓冲
        self.file.flush()?;

        // 2. 读取保留的条目（index < from_index）
        let all = Self::read_all_entries(&self.path)?;
        let kept: Vec<&RaftLogEntry> = all.iter().filter(|e| e.index < from_index).collect();

        // 🟠-3: 重建 term_for_index 映射（截断后仅含保留条目）
        {
            let mut map = self.term_for_index.lock();
            map.clear();
            for entry in &kept {
                map.insert(entry.index, entry.term);
            }
        }

        // 3. 重写文件
        self.file.get_ref().sync_all()?;
        let mut new_file = OpenOptions::new()
            .create(true)
            .truncate(true)
            .write(true)
            .open(&self.path)?;

        for entry in &kept {
            let mut buf = Vec::new();
            Self::encode_entry(&mut buf, entry)?;
            new_file.write_all(&buf)?;
        }
        new_file.sync_all()?;
        drop(new_file);

        // 4. 重新打开为 append 模式
        let append_file = OpenOptions::new()
            .create(true)
            .append(true)
            .open(&self.path)?;
        self.file = BufWriter::with_capacity(64 * 1024, append_file);
        self.next_index = from_index;
        Ok(())
    }
}
