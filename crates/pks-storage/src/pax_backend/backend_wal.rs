use super::*;
impl PaxBackend {
    /// WAL 是否启用（持久化模式）
    pub fn wal_is_enabled(&self) -> bool {
        self.wal.is_some()
    }

    /// 追加单条 WAL 条目（编码 + 写入 GroupCommitWal）
    pub(crate) fn wal_append(
        &self,
        table: &str,
        key: i64,
        op: wal_codec::PaxWalOp,
    ) -> std::io::Result<u64> {
        let Some(ref wal) = self.wal else {
            return Ok(0);
        };
        let entry = wal_codec::PaxWalEntry {
            table: table.to_string(),
            key,
            op,
        };
        // PaxWalOp → WalOpType 映射（与 GroupCommitWal 帧格式对齐）
        let wal_op = match &entry.op {
            wal_codec::PaxWalOp::Insert(_) => WalOpType::Insert,
            wal_codec::PaxWalOp::Update(_) => WalOpType::Update,
            wal_codec::PaxWalOp::Delete => WalOpType::Delete,
        };
        let data = entry.encode();
        // STORAGE-005：同步写入 write()（等 fsync），保证持久化语义
        wal.write(WalEntry::new(
            WalLsn(0),
            TxnId(0),
            WalLsn(0),
            wal_op,
            table.to_string(),
            key,
            data,
        ))
    }

    /// 批量追加 WAL 条目（1 次 LSN 分配 + 1 次 channel 交互）
    pub(crate) fn wal_append_batch(
        &self,
        entries: Vec<(String, i64, wal_codec::PaxWalOp)>,
    ) -> std::io::Result<u64> {
        let Some(ref wal) = self.wal else {
            return Ok(0);
        };
        if entries.is_empty() {
            return Ok(0);
        }
        let mut wal_entries = Vec::with_capacity(entries.len());
        for (table, key, op) in entries {
            let pax_entry = wal_codec::PaxWalEntry {
                table: table.clone(),
                key,
                op,
            };
            let data = pax_entry.encode();
            let wal_op = match &pax_entry.op {
                wal_codec::PaxWalOp::Insert(_) => WalOpType::Insert,
                wal_codec::PaxWalOp::Update(_) => WalOpType::Update,
                wal_codec::PaxWalOp::Delete => WalOpType::Delete,
            };
            wal_entries.push(WalEntry::new(
                WalLsn(0),
                TxnId(0),
                WalLsn(0),
                wal_op,
                table,
                key,
                data,
            ));
        }
        let lsns = wal.write_batch_async(wal_entries)?;
        Ok(lsns.last().copied().unwrap_or(0))
    }

    /// 同步屏障：等待所有异步 WAL 写入持久化到磁盘
    ///
    /// 发送一个同步写入（barrier），阻塞到后台线程 flush 完所有前置异步条目。
    pub(crate) fn wal_sync(&self) -> std::io::Result<()> {
        let Some(ref wal) = self.wal else {
            return Ok(());
        };
        // 编码一个合法的空 Insert entry 作为 barrier
        // table="" + key=0 + Insert(empty map) — replay 时因 table 不存在会被跳过
        let barrier_entry = wal_codec::PaxWalEntry {
            table: String::new(),
            key: 0,
            op: wal_codec::PaxWalOp::Insert(HashMap::new()),
        };
        wal.write(WalEntry::new(
            WalLsn(0),
            TxnId(0),
            WalLsn(0),
            WalOpType::Insert,
            String::new(),
            0,
            barrier_entry.encode(),
        ))?;
        Ok(())
    }

    /// WAL 检查点（轮转 pax.wal → pax.wal.old）
    ///
    /// 发送 Checkpoint 信号给后台线程；后台线程在 `flush_batch` 内识别信号后
    /// 调用 `maybe_rotate_file`（flush→rename→reopen），保证文件句柄同步切换。
    pub(crate) fn wal_checkpoint(&self) -> std::io::Result<()> {
        let Some(ref wal) = self.wal else {
            return Ok(());
        };
        wal.write(WalEntry::new(
            WalLsn(0),
            TxnId(0),
            WalLsn(0),
            WalOpType::Checkpoint,
            String::new(),
            0,
            Vec::new(),
        ))?;
        Ok(())
    }

    /// 回放 WAL（崩溃恢复）
    ///
    /// 17-🔴-1: 遇到首个损坏/撕裂帧时**停止重放**而非返回错误（尾部撕裂写是崩溃最
    /// 常见产物，停止即可——已重放完整帧仍有效）。
    ///   - `UnexpectedEof`：帧被截断 → 尾部撕裂，正常停止（info 日志）
    ///   - `InvalidData`：CRC 不匹配 / op 非法 → 中间或帧内损坏，停止但告警（warn 日志）
    ///
    /// 闭包内部错误（apply_fn）仍硬传播——那是业务逻辑失败，不是帧损坏。
    /// 审计 AUDIT-2026-08-10-BATCH5-1.4：WAL 回放表不存在校验
    /// 状态：❌ 审计误报
    /// 原因：wal_replay 本身不校验表存在性，但调用方（backend_impl.rs:63、
    ///       mod.rs open_path:899）在闭包内处理：若表不存在但 entity_graph
    ///       有定义，自动建空表；若 entity 也无定义，说明表已删除，跳过是正确的。
    /// 修复方向：无需修复。
    pub fn wal_replay<F>(&self, mut apply_fn: F) -> std::io::Result<usize>
    where
        F: FnMut(&str, i64, &wal_codec::PaxWalOp) -> std::io::Result<()>,
    {
        let wal_path = self.data_dir.join("pax.wal");
        if !wal_path.exists() {
            return Ok(0);
        }
        let reader = WalReader::open(&wal_path)?;
        let mut count = 0;
        let mut last_applied_lsn: u64 = 0; // CR-2026-09-06-D2：乱序检测基准
        for (entry_index, entry) in reader.enumerate() {
            let entry = match entry {
                Ok(e) => e,
                Err(e) => {
                    if e.kind() == std::io::ErrorKind::UnexpectedEof {
                        tracing::info!(
                            path = %wal_path.display(),
                            entry_index,
                            replayed = count,
                            error = %e,
                            "WAL replay stopped at torn tail frame"
                        );
                    } else {
                        tracing::warn!(
                            path = %wal_path.display(),
                            entry_index,
                            replayed = count,
                            error = %e,
                            "WAL replay stopped at corrupted frame"
                        );
                    }
                    break;
                }
            };
            let pax_entry = match wal_codec::PaxWalEntry::decode(&entry.data) {
                Ok(pe) => pe,
                Err(e) => {
                    tracing::warn!(
                        path = %wal_path.display(),
                        entry_index,
                        lsn = entry.lsn.0,
                        replayed = count,
                        error = %e,
                        "WAL replay decode failed, stopping at corrupted frame"
                    );
                    break;
                }
            };
            // B86: 传播闭包内部错误。
            // CR-2026-09-06-D2：物理乱序容忍——按帧到达（物理文件）序 apply。
            // 【2026-10-02 勘误】原注释称"LSN 分配与 channel send 有交错窗口
            // ……完整排序回放登记为后续工作"——该窗口已被同日 D4 修复关闭
            // （group_commit.rs send_gate，commit c1c22c1d：分配+checksum+send
            // 临界区内串行化，物理序恒=LSN 序）。端到端语义判据已验证：
            // tests/wal_ordering_e2e_tests.rs（并发 UPDATE→重开→同 key 终值
            // ==最大 LSN 提交值，5/5 绿）。下方告警保留：D4 之前落盘的存量
            // WAL 文件仍可能含倒置帧，回放遇之告警是正确的观测性行为。
            if entry.lsn.0 <= last_applied_lsn {
                tracing::warn!(
                    lsn = entry.lsn.0,
                    last_applied_lsn,
                    "WAL replay: non-monotonic LSN detected (concurrent-write interleave); \
                     same-key replay order may differ from commit order"
                );
            }
            last_applied_lsn = last_applied_lsn.max(entry.lsn.0);
            apply_fn(&pax_entry.table, pax_entry.key, &pax_entry.op)?;
            count += 1;
        }
        Ok(count)
    }

    /// 获取当前 LSN（供测试观测）
    #[doc(hidden)]
    pub fn wal_current_lsn(&self) -> u64 {
        self.wal.as_ref().map_or(0, |w| w.current_lsn())
    }

    /// 索引恢复键集（plan61 P0.1 权威持久化二级索引，2026-10-07）：
    /// `pax.wal` ∪ `pax.wal.old` 中该表的全部行键 ∪ bitcask 热区该表行键。
    ///
    /// 用途：executor 侧落盘索引缓存加载后，以本键集圈定「快照扫描之后可能
    /// 变过的键」，逐键 `storage.get` 点查对账（存储重启态即真相）——加速层
    /// 永不允许成为事实源（BATCH-29），本方法只圈键不供值。
    ///
    /// 键集三源的理由：
    /// - `pax.wal`：快照后未轮转的写（与 open 路径重放面完全一致——correction
    ///   对齐的正是「backend 自己恢复出来的状态」）；
    /// - `pax.wal.old`：快照后发生轮转、尚未被下次轮转清理的上一段（轮转不
    ///   flush 数据表，这段里的 bitcask 路由写在重启后经 bitcask 自身恢复仍
    ///   存活，漏圈 = 缓存假阴性）；
    /// - bitcask 热区：WAL 条目可能已随两次轮转消失、但 bitcask journal 自身
    ///   持久的行（热区水位受 HOT_REGION_MAX_ROWS 强制旋转约束，有界）。
    ///
    /// 撕裂尾纪律与 [`Self::wal_replay`] 一致：读到首个损坏帧即停止该文件
    /// （backend open 路径对 pax.wal 同款停止——键集与存储恢复面保持一致，
    /// 撕裂帧之后的写两边都看不见，缓存不会比存储更「新」）。
    /// WAL 关闭（ephemeral / 聚类共识模式）返回空集：pax.wal 不存在即空，
    /// bitcask 热区仍扫（ephemeral 下进程内热区照常有值，对账幂等无害）。
    pub fn index_recovery_keys(&self, table: &str) -> PksResult<Vec<i64>> {
        let mut keys: std::collections::HashSet<i64> = std::collections::HashSet::new();
        let wal_path = self.data_dir.join("pax.wal");
        let old_path = wal_path.with_extension("wal.old");
        for path in [wal_path, old_path] {
            if !path.exists() {
                continue;
            }
            let reader = match WalReader::open(&path) {
                Ok(r) => r,
                Err(_) => continue, // 打不开（权限/占用）：该源放弃，键集欠收由点查对账兜正确性
            };
            for entry in reader {
                let entry = match entry {
                    Ok(e) => e,
                    Err(_) => break, // 撕裂/损坏尾：停止本文件（同 wal_replay 纪律）
                };
                let pax_entry = match wal_codec::PaxWalEntry::decode(&entry.data) {
                    Ok(pe) => pe,
                    Err(_) => break,
                };
                if pax_entry.table == table {
                    keys.insert(pax_entry.key);
                }
            }
        }
        // bitcask 热区行键（bounded：HOT_REGION_MAX_ROWS 水位强制旋转约束）
        if let Ok(rows) =
            pks_common::storage_backend::StorageBackend::scan(&self.bitcask, table)
        {
            for row in rows {
                keys.insert(row.key);
            }
        }
        Ok(keys.into_iter().collect())
    }
}
