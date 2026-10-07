use super::*;
impl RaftStateMachine for PksDbStateMachine {
    fn apply(&self, entry: &RaftLogEntry) -> PksResult<()> {
        // 防止重复 apply（精确去重）。
        //
        // 此前用高水位 `entry.index <= applied_index` 判重，在并发 replicate_batch
        // 场景下会误杀：index=6 的线程先 apply 后，index=2 的线程发现 `2 <= 6`
        // 就静默跳过 → 数据丢失。改用 HashSet 精确记录每个已 apply 的 index，
        // 与 apply 顺序无关（CheckPoint/CLR 等空 op 也记录，防重复消耗）。
        //
        // CR-2026-09-06-E3：幂等键从 index 扩为 (index, term)。
        // 日志分叉场景（Leader 崩溃后新 Leader 以不同 term 重发同一 index 的
        // 条目），Follower truncate_divergent_entries 截断了日志，但状态机
        // 无法回滚已 apply 的旧 term 条目；若仍按 index 判重，新 term 条目
        // 会被跳过 → 该副本状态机永久缺失该条目（State Machine Safety 违例，
        // 副本静默分叉）。键入 (index, term) 后，不同 term 的重发会被重新
        // apply（同 key last-write-wins，与 Leader 终态一致）。
        // 内存代价：(u64,u64) 16 字节 vs 原 u64 8 字节，快照恢复时清空重建。
        {
            let mut applied = self.applied_indices.lock();
            // Multi-Raft：各 shard 日志索引空间相互独立且共享本状态机——去重键
            // 必须含 shard_id，否则跨 shard 同 (index,term) 的不同条目会被误判
            // 重复而静默丢弃（副本 schema/数据静默缺失）。
            if !applied.insert((entry.shard_id, entry.index, entry.term)) {
                tracing::debug!(
                    shard = entry.shard_id,
                    index = entry.index,
                    term = entry.term,
                    "skipping already-applied log entry (idempotence guard)"
                );
                return Ok(());
            }
        }

        // Apply WalEntry 到存储引擎
        self.apply_wal_entry(&entry.wal_entry)?;

        // 更新 last_applied（高水位，仍用于 snapshot/restore 的快位置）
        self.applied_term.store(entry.term, Ordering::SeqCst);
        self.applied_index.store(entry.index, Ordering::SeqCst);

        Ok(())
    }

    fn create_snapshot(&self) -> PksResult<Snapshot> {
        let index = self.applied_index.load(Ordering::SeqCst);
        let term = self.applied_term.load(Ordering::SeqCst);

        // 🟠-2 修复：快照生成期间冻结 storage 写入，保证全表 scan_raw 读到同一逻辑时间点。
        // create_snapshot 频率低（日志压缩时触发），持有时间 ~scan 全表耗时（秒级）。
        // 正常 DML apply 每次仅短暂持锁（单次 insert/update/delete），开销可忽略。
        let _freeze_guard = self.snapshot_freeze.lock();

        // 序列化全表数据为二进制快照
        // 格式：[table_count: u32] [对每个表: name_len(u32) name(utf8) row_count(u32) [key(i64) val_len(u32) val(bytes)]...]
        let mut data = Vec::new();
        let tables = self.storage.list_tables()?;

        data.extend_from_slice(&(tables.len() as u32).to_le_bytes());
        for table in &tables {
            let name_bytes = table.as_bytes();
            data.extend_from_slice(&(name_bytes.len() as u32).to_le_bytes());
            data.extend_from_slice(name_bytes);

            let rows = self.storage.scan_raw(table)?;
            data.extend_from_slice(&(rows.len() as u32).to_le_bytes());
            for (key, val) in &rows {
                data.extend_from_slice(&key.to_le_bytes());
                data.extend_from_slice(&(val.len() as u32).to_le_bytes());
                data.extend_from_slice(val);
            }
        }

        tracing::info!(
            tables = tables.len(),
            bytes = data.len(),
            index,
            term,
            "snapshot created"
        );

        Ok(Snapshot {
            last_included_index: index,
            last_included_term: term,
            data,
        })
    }

    fn restore_snapshot(&self, snapshot: &Snapshot) -> PksResult<()> {
        if snapshot.data.is_empty() {
            // 空快照：只恢复 last_applied
            self.restore_applied(AppliedPosition {
                term: snapshot.last_included_term,
                index: snapshot.last_included_index,
            });
            return Ok(());
        }

        let data = &snapshot.data[..];
        let mut pos = 0;

        fn read_u32(data: &[u8], pos: &mut usize) -> PksResult<u32> {
            if *pos + 4 > data.len() {
                return Err(crate::error::PksError::Internal("snapshot data truncated: u32".into()));
            }
            let v =
                u32::from_le_bytes([data[*pos], data[*pos + 1], data[*pos + 2], data[*pos + 3]]);
            *pos += 4;
            Ok(v)
        }

        fn read_i64(data: &[u8], pos: &mut usize) -> PksResult<i64> {
            if *pos + 8 > data.len() {
                return Err(crate::error::PksError::Internal("snapshot data truncated: i64".into()));
            }
            let v = i64::from_le_bytes([
                data[*pos],
                data[*pos + 1],
                data[*pos + 2],
                data[*pos + 3],
                data[*pos + 4],
                data[*pos + 5],
                data[*pos + 6],
                data[*pos + 7],
            ]);
            *pos += 8;
            Ok(v)
        }

        let table_count = read_u32(data, &mut pos)?;
        // 安全修复：table_count 来自网络（Raft 对端快照），未封顶时恶意/损坏的
        // 快照可声称 table_count = u32::MAX，在首次截断前空转 ~43 亿次循环。
        // 实际表名/行数读取有截断守卫会提前退出，这里补齐顶层对称校验省 CPU。
        const MAX_SNAPSHOT_TABLES: u32 = 1_000_000;
        if table_count > MAX_SNAPSHOT_TABLES {
            return Err(crate::error::PksError::CapacityExceeded(pks_common::i18n::msg(
                "snapshot declares {0} tables, exceeding cap {1} (rejecting CPU exhaustion)",
                &[&table_count.to_string(), &MAX_SNAPSHOT_TABLES.to_string()],
            )));
        }
        // Bug 2 修复：收集快照中的表名，用于后续重初始化 generation。
        // 不能用 list_tables()——快照可能含 row_count=0 的表（insert_binary 未调用
        // → namespace 未创建 → list_tables 漏掉这些表 → generation 重初始化丢失）。
        let mut snapshot_tables: Vec<String> = Vec::with_capacity(table_count as usize);
        for _ in 0..table_count {
            let name_len = read_u32(data, &mut pos)? as usize;
            if pos + name_len > data.len() {
                return Err(crate::error::PksError::Internal(
                    pks_common::i18n::msg("snapshot data truncated: table name", &[]).into(),
                ));
            }
            let table = std::str::from_utf8(&data[pos..pos + name_len])
                .map_err(|e| crate::error::PksError::Internal(format!("table name UTF-8 error: {}", e)))?
                .to_string();
            pos += name_len;
            snapshot_tables.push(table.clone());

            let row_count = read_u32(data, &mut pos)?;
            // 🟠-17.11 修复：row_count 来自网络快照，无上限时恶意快照传 u32::MAX
            // → ~4.3G 次循环 insert_binary 导致 CPU 耗尽 DoS。
            // table_count 已有 100 万上限，此处对 row_count 加 1 亿/表上限。
            const MAX_SNAPSHOT_ROWS_PER_TABLE: u32 = 100_000_000;
            if row_count > MAX_SNAPSHOT_ROWS_PER_TABLE {
                return Err(crate::error::PksError::CapacityExceeded(pks_common::i18n::msg(
                    "snapshot declares table {0} with {1} rows, exceeding cap {2} (rejecting CPU exhaustion)",
                    &[
                        &table,
                        &row_count.to_string(),
                        &MAX_SNAPSHOT_ROWS_PER_TABLE.to_string(),
                    ],
                )));
            }
            for _ in 0..row_count {
                let key = read_i64(data, &mut pos)?;
                let val_len = read_u32(data, &mut pos)? as usize;
                if pos + val_len > data.len() {
                    return Err(crate::error::PksError::Internal(
                        pks_common::i18n::msg("snapshot data truncated: row data", &[]).into(),
                    ));
                }
                let val = data[pos..pos + val_len].to_vec();
                pos += val_len;

                // 反序列化 CompactValue 并写入存储
                let mut values = Vec::new();
                let mut remaining = &val[..];
                while let Some((cv, consumed)) =
                    crate::storage::binary_codec::decoding::decode_value_from_bytes(remaining)
                {
                    values.push(cv);
                    remaining = &remaining[consumed..];
                }
                self.storage.insert_binary(&table, key, &values)?;
            }
        }

        self.restore_applied(AppliedPosition {
            term: snapshot.last_included_term,
            index: snapshot.last_included_index,
        });

        // Bug 2 补全（snapshot→generation 联动）：Snapshot 恢复后清空并重初始化
        // 所有表的 generation。这使该节点内存中残留的旧缓存条目无法通过 generation
        // 校验（任何读旧 generation 的缓存都会 mismatch 而失效），防止 Snapshot 前
        // 的过期缓存数据在恢复后返回（缓存中毒）。clear() 由 DashMap 保证原子性。
        // 用 clear 而非"递增现有项"：避免已删除表的残留 generation 条目漏网。
        //
        // 表名来源：从快照解析的 snapshot_tables（包含 row_count=0 的空表），
        // 而非 list_tables()——后者只返回已注册 namespace，空表未 insert_binary
        // → namespace 不存在 → 漏初始化 generation。
        if let Some(gens) = self.table_generations.lock().clone() {
            gens.clear();
            for table in &snapshot_tables {
                gens.insert(table.clone(), Arc::new(AtomicU64::new(1)));
            }
            tracing::info!(
                table_count = snapshot_tables.len(),
                "table_generations reset after snapshot restore (cleared and re-initialized)"
            );
        }

        tracing::info!(
            index = snapshot.last_included_index,
            term = snapshot.last_included_term,
            bytes = snapshot.data.len(),
            "snapshot restore completed"
        );

        Ok(())
    }

    fn last_applied(&self) -> AppliedPosition {
        AppliedPosition {
            term: self.applied_term.load(Ordering::SeqCst),
            index: self.applied_index.load(Ordering::SeqCst),
        }
    }

    fn as_any(&self) -> &dyn std::any::Any {
        self
    }
}

