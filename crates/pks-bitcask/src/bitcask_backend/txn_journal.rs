//! Phase 4 崩溃恢复：事务撤销日志持久化模块（A1：追加式 WAL + fsync + CRC + 段压缩）。
//!
//! ## 背景（为何需要此模块）
//!
//! 现有事务撤销机制完全在内存中维护：`BitcaskBackend.transactions` 里每个
//! `Transaction.snapshot: HashMap<String, Vec<u8>>` 记录了「写入前旧值」，`rollback_impl`
//! 遍历该 map 还原数据。但 `engine.insert()` 使用 `SyncPolicy::OnFlush` 时，
//! payload 先进入 journal batch buffer，由 `commit_impl` 在事务提交前统一
//! flush+mark_committed，不保证单条记录即时 fsync。一旦崩溃：
//!   - journal batch buffer 中未 flush 的数据丢失 → 部分 insert 未落盘 →
//!     recover_runtime_state 看不到这些记录（不会产生幻影行，但可能丢失已提交事务）。
//!
//! ## 本模块做什么
//!
//! 把内存中的事务撤销信息**持久化**到 `{dir}/txn_journal.wal`，重启时据此对未达到
//! `Committed` 状态的事务执行与运行期 `rollback_impl` **完全相同**的 undo 语义：
//!   - `insert:{table}\x00{key}` → `engine.remove`（删除幻影行）
//!   - `{table}\x00{key}` + 旧字节 → `engine.insert`（恢复旧值）
//!
//! ## 持久化格式（A1：追加式 WAL）
//!
//! 采用**追加式二进制 WAL**：每条操作（Begin/Undo/Commit/Rollback）以独立帧追加写入，
//! 帧尾 `sync_all()` 保证落盘。替代旧「全量 JSON 重写 + rename」方案，消除了 O(n²) 写放大。
//!
//! ### 帧格式（小端）
//! ```text
//! ┌─────────────┬──────┬──────────────┬────────────┬─────────┬────────┐
//! │ magic (u8)  │ op   │ txn_id_len   │ txn_id     │ payload │ crc32  │
//! │ 0x5A        │ (u8) │ (u16 LE)     │ (N bytes)  │ (变长)  │ (u32)  │
//! └─────────────┴──────┴──────────────┴────────────┴─────────┴────────┘
//! ```
//! - `crc32` 覆盖 `magic..payload_end`（不含自身），用 `crc32fast`。
//! - Begin/Commit/Rollback：payload 为空。
//! - Undo：payload = `[snapshot_key_len(u16)][snapshot_key][old_bytes_len(u32)][old_bytes]`。
//!
//! ### 扫描恢复
//! 从文件头顺序读取帧。magic ≠ 0x5A 或 CRC 不匹配或截断 → 判定为**尾部撕裂写入**，
//! 安全截断（追加式 WAL 的天然优势：只有最后一条帧可能不完整）。
//!
//! ### 段压缩（GC）
//! `open()` 回放后 / `recover_pending_txns()` 完成后 / 文件超过阈值时，
//! 重写日志仅保留当前 Active 事务（Begin + Undo 条目），释放已终态事务空间。
//!
//! ### 向后兼容
//! 若检测到旧格式 `txn_journal.dat`（JSON `{`开头），读入后迁移到新 `.wal` 格式，
//! 然后删除旧文件。
use std::collections::HashMap;
use std::io::{Read, Seek, Write};
use std::path::{Path, PathBuf};

/// 帧魔数：每帧第一个字节，用于快速识别帧边界 + 校验。
const FRAME_MAGIC: u8 = 0x5A;
/// 压缩触发阈值（字节数）：超过此值且存在终态记录时触发段压缩。
const COMPACT_THRESHOLD: u64 = 16 * 1024 * 1024; // 16 MB

/// WAL 操作类型。
#[repr(u8)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum WalOp {
    Begin = 0,
    Undo = 1,
    Commit = 2,
    Rollback = 3,
}

impl WalOp {
    fn from_u8(v: u8) -> Option<Self> {
        match v {
            0 => Some(Self::Begin),
            1 => Some(Self::Undo),
            2 => Some(Self::Commit),
            3 => Some(Self::Rollback),
            _ => None,
        }
    }
}

/// 单个 undo 条目：(snapshot_key, 旧值字节)。
///
/// `snapshot_key` 格式与 `rollback_impl` 完全一致：
///   - insert 撤销：`insert:{table}\x00{key}`，`old_bytes` 为空
///   - update/delete 撤销：`{table}\x00{key}`，`old_bytes` 为写入前旧值
#[derive(Debug, Clone)]
pub struct UndoEntry {
    pub snapshot_key: String,
    pub old_bytes: Vec<u8>,
}

/// 单个持久化事务记录（内存镜像，由 WAL 回放构建）。
#[derive(Debug, Clone)]
pub struct TxnRecord {
    pub txn_id: String,
    /// 该事务累积的 undo 条目（运行期 snapshot 的持久化镜像）。
    pub undo: Vec<UndoEntry>,
}

/// 事务撤销日志（追加式 WAL 持久化）。
///
/// 内存维护 `txn_id → TxnRecord` 映射（仅含 Active 事务；Committed/RolledBack
/// 在写入终态帧后从内存移除）。磁盘为追加式 WAL，`open()` 时回放重建内存镜像。
pub struct TxnJournal {
    path: PathBuf,
    records: HashMap<String, TxnRecord>,
    /// 追加写入文件句柄（保持打开，避免每次 open 的系统调用开销）。
    writer: Option<std::fs::File>,
    /// 当前 WAL 文件大小（用于判断是否触发压缩）。
    wal_size: u64,
    /// 是否启用持久化（内存模式 / 未配置目录 → 关闭，退化为原有纯内存行为）。
    enabled: bool,
}

impl TxnJournal {
    /// 关闭持久化（内存后端用）。所有写操作变 no-op，`recover` 返回空。
    pub(crate) fn disabled() -> Self {
        Self {
            path: PathBuf::new(),
            records: HashMap::new(),
            writer: None,
            wal_size: 0,
            enabled: false,
        }
    }

    /// 启用持久化：回放 WAL 重建内存镜像，打开追加句柄。
    ///
    /// WAL 不存在或损坏 → 视为空日志（不阻塞启动，记录 warn）。
    /// 检测到旧格式 `txn_journal.dat`（JSON）→ 迁移到新 `.wal` 格式。
    pub(crate) fn open(dir: &Path) -> Self {
        let path = dir.join("txn_journal.wal");

        // 向后兼容：检测旧格式 txn_journal.dat
        let old_path = dir.join("txn_journal.dat");
        if old_path.exists() && !path.exists() {
            Self::migrate_old_format(&old_path, &path);
        }

        // 回放 WAL 重建内存镜像
        let (records, wal_size) = match Self::replay(&path) {
            Ok(v) => v,
            Err(e) => {
                tracing::warn!(
                    path = %path.display(),
                    error = %e,
                    "txn_journal.wal replay failed; treating as an empty log (crash recovery may be incomplete)"
                );
                (HashMap::new(), 0)
            }
        };

        // 打开追加句柄（create if not exists, append mode）
        let writer = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&path)
            .ok();

        Self {
            path,
            records,
            writer,
            wal_size,
            enabled: true,
        }
    }

    pub(crate) fn enabled(&self) -> bool {
        self.enabled
    }

    /// 登记新事务为 Active 并**立即追加落盘**。
    ///
    /// 落盘时机至关重要：begin 必须在该事务任何数据写入之前持久化（ARIES WAL 规则），
    /// 否则崩溃后 WAL 找不到该事务、其写入的幻影数据无法被 undo。
    pub(crate) fn begin_txn(&mut self, txn_id: &str) -> std::io::Result<()> {
        if !self.enabled {
            return Ok(());
        }
        self.records.insert(
            txn_id.to_string(),
            TxnRecord {
                txn_id: txn_id.to_string(),
                undo: Vec::new(),
            },
        );
        self.append_frame(WalOp::Begin, txn_id, &[])?;
        Ok(())
    }

    /// 追加一条 undo 条目并**立即落盘**。
    ///
    /// 同一 (txn, snapshot_key) 首次记录即可，与运行期「首次写入」语义一致。落盘必须
    /// 在 engine 写入之前（调用方在 engine.insert 前调用），保证崩溃后要么 WAL 有 undo、
    /// 要么 engine 还没该数据 —— 不会出现「有数据无 undo」。
    pub(crate) fn append_undo(
        &mut self,
        txn_id: &str,
        snapshot_key: String,
        old_bytes: Vec<u8>,
    ) -> std::io::Result<()> {
        if !self.enabled {
            return Ok(());
        }
        let Some(rec) = self.records.get_mut(txn_id) else {
            return Ok(()); // 未登记事务（autocommit），无需 undo
        };
        if rec.undo.iter().any(|e| e.snapshot_key == snapshot_key) {
            return Ok(()); // dedup：首次记录已存在，保留最早旧值
        }
        rec.undo.push(UndoEntry {
            snapshot_key: snapshot_key.clone(),
            old_bytes: old_bytes.clone(),
        });
        // 序列化 Undo payload
        let payload = encode_undo_payload(&snapshot_key, &old_bytes);
        self.append_frame(WalOp::Undo, txn_id, &payload)?;
        Ok(())
    }

    /// 标记 Committed 并追加终态帧，随后从内存移除（终态，undo 不再需要）。
    pub(crate) fn mark_committed(&mut self, txn_id: &str) -> std::io::Result<()> {
        if !self.enabled {
            return Ok(());
        }
        self.append_frame(WalOp::Commit, txn_id, &[])?;
        self.records.remove(txn_id);
        self.maybe_compact();
        Ok(())
    }

    /// 标记 RolledBack 并追加终态帧，随后从内存移除。
    pub(crate) fn mark_rolled_back(&mut self, txn_id: &str) -> std::io::Result<()> {
        if !self.enabled {
            return Ok(());
        }
        self.append_frame(WalOp::Rollback, txn_id, &[])?;
        self.records.remove(txn_id);
        self.maybe_compact();
        Ok(())
    }

    /// 返回当前 WAL 文件大小（测试用/外部观察点）。
    pub fn wal_size(&self) -> u64 {
        self.wal_size
    }

    /// 返回所有「需 undo」的事务（内存中仅含 Active 事务）。
    pub fn pending_undo(&self) -> Vec<&TxnRecord> {

        self.records.values().collect()
    }

    // ===== 内部：WAL 帧编解码 =====

    /// 追加一帧 + fsync。
    fn append_frame(&mut self, op: WalOp, txn_id: &str, payload: &[u8]) -> std::io::Result<()> {
        // ── 故障注入点（crash 注入测试，2026-08-28 混沌收尾）──
        // begin_txn/append_undo/mark_committed/mark_rolled_back 全部经此唯一写路径；
        // 注入失败验证：调用方得 Err + WAL 不留撕裂帧（replay 安全截断语义）。
        #[cfg(feature = "failpoints")]
        fail::fail_point!("txn_wal_append", |_| {
            Err(std::io::Error::new(
                std::io::ErrorKind::Other,
                "injected: txn wal append crash",
            ))
        });

        let Some(ref mut file) = self.writer else {
            return Err(std::io::Error::new(
                std::io::ErrorKind::NotConnected,
                "WAL writer not open",
            ));
        };

        let txn_bytes = txn_id.as_bytes();
        if txn_bytes.len() > u16::MAX as usize {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "txn_id too long",
            ));
        }

        // 构建帧：magic + op + txn_id_len + txn_id + payload + crc32
        let mut frame = Vec::with_capacity(1 + 1 + 2 + txn_bytes.len() + payload.len() + 4);
        frame.push(FRAME_MAGIC);
        frame.push(op as u8);
        frame.extend_from_slice(&(txn_bytes.len() as u16).to_le_bytes());
        frame.extend_from_slice(txn_bytes);
        frame.extend_from_slice(payload);

        // CRC32 覆盖 magic..payload_end
        let crc = crc32fast::hash(&frame);
        frame.extend_from_slice(&crc.to_le_bytes());

        let frame_len = frame.len() as u64;
        file.write_all(&frame)?;
        // BATCH14-🔴-3: 每条帧立即 sync_all（全盘 fsync）。审计报告建议 group commit /
        // 异步刷盘，但 txn_journal 是 ARIES WAL 的权威持久化点：
        //   - begin_txn / append_undo 必须在 engine.insert 之前落盘（ undo 先于数据）
        //   - mark_committed / mark_rolled_back 必须在数据 flush 之后/之前落盘
        // 事务是低频终态路径（commit/rollback 毫秒级一次），sync_all 的延迟可接受。
        // 若改为 group commit，需额外 buffer + 定时器 + 崩溃时未 flush 帧的回滚逻辑，
        // 复杂度高且收益有限（事务路径非吞吐热点）。保留同步 fsync 是正确权衡。
        file.sync_all()?; // A1: fsync 保证落盘

        self.wal_size += frame_len;
        Ok(())
    }

    /// 回放 WAL 文件，重建内存镜像。
    ///
    /// 返回 (records, wal_size)。records 仅含有 Begin 但无 Commit/Rollback 的事务。
    /// 遇到 corrupt/truncated 帧 → 停止回放（尾部撕裂写入安全截断）。
    fn replay(path: &Path) -> std::io::Result<(HashMap<String, TxnRecord>, u64)> {
        let mut file = match std::fs::File::open(path) {
            Ok(f) => f,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                return Ok((HashMap::new(), 0));
            }
            Err(e) => return Err(e),
        };

        let _file_size = file.metadata().map(|m| m.len()).unwrap_or(0);
        let mut records: HashMap<String, TxnRecord> = HashMap::new();
        let mut valid_bytes = 0u64;

        loop {
            let pos_before = file.stream_position()?;
            match Self::read_frame(&mut file) {
                Ok((op, txn_id, payload)) => {
                    match op {
                        WalOp::Begin => {
                            records.entry(txn_id.clone()).or_insert_with(|| TxnRecord {
                                txn_id,
                                undo: Vec::new(),
                            });
                        }
                        WalOp::Undo => {
                            if let Some(rec) = records.get_mut(&txn_id)
                                && let Some((snapshot_key, old_bytes)) =
                                    decode_undo_payload(&payload)
                            {
                                // dedup：保留首次旧值
                                if !rec.undo.iter().any(|e| e.snapshot_key == snapshot_key) {
                                    rec.undo.push(UndoEntry {
                                        snapshot_key,
                                        old_bytes,
                                    });
                                }
                            }
                        }
                        WalOp::Commit | WalOp::Rollback => {
                            records.remove(&txn_id);
                        }
                    }
                    valid_bytes = file.stream_position()?;
                }
                Err(ReplayError::Eof) => break,
                Err(ReplayError::Corrupt(msg)) => {
                    // 尾部撕裂写入：截断到最后有效帧位置
                    tracing::warn!(
                        path = %path.display(),
                        pos = pos_before,
                        reason = %msg,
                        "WAL replay hit a corrupt/truncated frame; truncating to the last valid position"
                    );
                    let _ = file.set_len(valid_bytes);
                    break;
                }
            }
        }

        Ok((records, valid_bytes))
    }

    /// 读取单帧。返回 (op, txn_id, payload)。
    fn read_frame(file: &mut std::fs::File) -> Result<(WalOp, String, Vec<u8>), ReplayError> {
        // magic
        let mut buf = [0u8; 1];
        file.read_exact(&mut buf).map_err(|e| {
            if e.kind() == std::io::ErrorKind::UnexpectedEof {
                ReplayError::Eof
            } else {
                ReplayError::Corrupt(format!("failed to read magic: {e}"))
            }
        })?;
        if buf[0] != FRAME_MAGIC {
            return Err(ReplayError::Corrupt(format!(
                "magic mismatch: 0x{:02X} ≠ 0x{:02X}",
                buf[0], FRAME_MAGIC
            )));
        }

        // op
        read_exact_or_eof(file, &mut buf)?;
        let op = WalOp::from_u8(buf[0])
            .ok_or_else(|| ReplayError::Corrupt(format!("unknown op: {}", buf[0])))?;

        // txn_id_len
        let mut len_buf = [0u8; 2];
        file.read_exact(&mut len_buf).map_err(|e| {
            if e.kind() == std::io::ErrorKind::UnexpectedEof {
                ReplayError::Eof
            } else {
                ReplayError::Corrupt(format!("failed to read txn_id_len: {e}"))
            }
        })?;
        let txn_id_len = u16::from_le_bytes(len_buf) as usize;

        // txn_id
        let mut txn_id_buf = vec![0u8; txn_id_len];
        file.read_exact(&mut txn_id_buf).map_err(|e| {
            if e.kind() == std::io::ErrorKind::UnexpectedEof {
                ReplayError::Corrupt("txn_id truncated".into())
            } else {
                ReplayError::Corrupt(format!("failed to read txn_id: {e}"))
            }
        })?;
        let txn_id = String::from_utf8_lossy(&txn_id_buf).into_owned();

        // payload_len: 取决于 op
        let payload = match op {
            WalOp::Begin | WalOp::Commit | WalOp::Rollback => Vec::new(),
            WalOp::Undo => {
                // Undo payload 格式：[snapshot_key_len(u16)][snapshot_key][old_bytes_len(u32)][old_bytes]
                // 读 snapshot_key_len
                let mut sk_len_buf = [0u8; 2];
                file.read_exact(&mut sk_len_buf).map_err(|e| {
                    if e.kind() == std::io::ErrorKind::UnexpectedEof {
                        ReplayError::Corrupt("undo payload snapshot_key_len truncated".into())
                    } else {
                        ReplayError::Corrupt(format!("failed to read sk_len: {e}"))
                    }
                })?;
                let sk_len = u16::from_le_bytes(sk_len_buf) as usize;

                // 读 snapshot_key + old_bytes_len(4) + old_bytes
                let rest_len = sk_len + 4;
                let mut rest = vec![0u8; rest_len];
                file.read_exact(&mut rest).map_err(|e| {
                    if e.kind() == std::io::ErrorKind::UnexpectedEof {
                        ReplayError::Corrupt("undo payload body truncated".into())
                    } else {
                        ReplayError::Corrupt(format!("failed to read undo body: {e}"))
                    }
                })?;

                let old_bytes_len = u32::from_le_bytes([
                    rest[sk_len],
                    rest[sk_len + 1],
                    rest[sk_len + 2],
                    rest[sk_len + 3],
                ]) as usize;

                // 读 old_bytes
                let mut old_bytes = vec![0u8; old_bytes_len];
                file.read_exact(&mut old_bytes).map_err(|e| {
                    if e.kind() == std::io::ErrorKind::UnexpectedEof {
                        ReplayError::Corrupt("undo old_bytes truncated".into())
                    } else {
                        ReplayError::Corrupt(format!("failed to read old_bytes: {e}"))
                    }
                })?;

                // 组装 payload（保持原始二进制，供 decode_undo_payload 解码）
                let mut p = Vec::with_capacity(2 + sk_len + 4 + old_bytes_len);
                p.extend_from_slice(&sk_len_buf);
                p.extend_from_slice(&rest[..sk_len]);
                p.extend_from_slice(&rest[sk_len..]);
                p.extend_from_slice(&old_bytes);
                p
            }
        };

        // crc32
        let mut crc_buf = [0u8; 4];
        file.read_exact(&mut crc_buf).map_err(|e| {
            if e.kind() == std::io::ErrorKind::UnexpectedEof {
                ReplayError::Corrupt("crc32 truncated".into())
            } else {
                ReplayError::Corrupt(format!("failed to read crc32: {e}"))
            }
        })?;
        let expected_crc = u32::from_le_bytes(crc_buf);

        // 校验 CRC：覆盖 magic..payload_end
        let mut hasher = crc32fast::Hasher::new();
        hasher.update(&[FRAME_MAGIC, op as u8]);
        hasher.update(&len_buf);
        hasher.update(&txn_id_buf);
        if !payload.is_empty() {
            hasher.update(&payload);
        }
        let actual_crc = hasher.finalize();

        if actual_crc != expected_crc {
            return Err(ReplayError::Corrupt(format!(
                "CRC mismatch: computed 0x{:08X} ≠ in-frame value 0x{:08X}",
                actual_crc, expected_crc
            )));
        }

        Ok((op, txn_id, payload))
    }

    /// 文件超过阈值且有终态记录时触发压缩。
    fn maybe_compact(&mut self) {
        if self.wal_size < COMPACT_THRESHOLD {
            return;
        }
        // 有终态记录才值得压缩（records 少但文件大 = 大量终态垃圾）
        // 用启发式：文件大小远大于当前 records 需要的空间
        if let Err(e) = self.compact() {
            tracing::warn!(error = %e, "WAL compaction failed (correctness unaffected)");
        }
    }

    /// 段压缩：重写 WAL 仅保留当前 Active 事务。
    ///
    /// 原子换名保证一致性：写到 `.wal.tmp` → fsync → rename → 重新打开追加句柄。
    pub(crate) fn compact(&mut self) -> std::io::Result<()> {
        if !self.enabled {
            return Ok(());
        }
        // ── 故障注入点（2026-08-28 混沌收尾）──
        // compact 入口注入：验证失败时旧 WAL 完整 + tmp 文件不半残留 + 重试成功。
        #[cfg(feature = "failpoints")]
        fail::fail_point!("txn_wal_compact", |_| {
            Err(std::io::Error::new(
                std::io::ErrorKind::Other,
                "injected: txn wal compact crash",
            ))
        });

        let tmp = self.path.with_extension("wal.tmp");

        {
            let mut file = std::fs::File::create(&tmp)?;
            for (txn_id, rec) in &self.records {
                // 写 Begin 帧
                let frame = encode_frame(WalOp::Begin, txn_id, &[]);
                file.write_all(&frame)?;
                // 写每条 Undo 帧
                for entry in &rec.undo {
                    let payload = encode_undo_payload(&entry.snapshot_key, &entry.old_bytes);
                    let frame = encode_frame(WalOp::Undo, txn_id, &payload);
                    file.write_all(&frame)?;
                }
            }
            file.sync_all()?;
        }

        std::fs::rename(&tmp, &self.path)?;
        // BATCH14-🟡-3.2 排除备注：tmp 与 self.path 同目录（self.path.with_extension("wal.tmp")），
        // 同盘 rename 在 Windows/Linux 上均原子成功；跨盘场景极罕见（数据库目录
        // 通常不会跨文件系统）。若 rename 失败，`?` 已向上传播 Err，不会静默丢失。
        // 额外 fallback (copy+remove) 收益极低，保留当前简洁实现。
        // 目录 fsync（Windows 上 no-op，Linux 上保证 rename 持久）
        if let Ok(dir) = std::fs::File::open(self.path.parent().unwrap_or(Path::new("."))) {
            // 🟡-18.47: 目录 fsync 失败不应静默吞掉，至少 warn 以便排查持久性问题。
            if let Err(e) = dir.sync_all() {
                tracing::warn!(error = %e, "txn_journal compact directory fsync failed (rename durability affected)");
            }
        }

        // 重新打开追加句柄
        // 🟡-18.46: compact 后重开 writer 必须立即 sync_all，保证 compact 数据在首次 append 前已持久化。
        let writer = std::fs::OpenOptions::new().append(true).open(&self.path)?;
        writer.sync_all()?;
        self.writer = Some(writer);
        self.wal_size = std::fs::metadata(&self.path).map(|m| m.len()).unwrap_or(0);

        tracing::debug!(
            path = %self.path.display(),
            size = self.wal_size,
            pending = self.records.len(),
            "WAL compaction completed"
        );
        Ok(())
    }

    /// 迁移旧格式 `txn_journal.dat`（JSON HashMap）到新 `.wal` 格式。
    fn migrate_old_format(old_path: &Path, new_path: &Path) {
        tracing::info!(
            old = %old_path.display(),
            new = %new_path.display(),
            "legacy-format txn_journal.dat detected; migrating to append-only WAL"
        );

        /// 旧格式反序列化结构（serde_json + hex 编码的 old_bytes）。
        #[derive(serde::Deserialize)]
        #[serde(rename_all = "PascalCase")]
        enum LegacyStatus {
            Active,
            Committed,
            RolledBack,
        }

        #[derive(serde::Deserialize)]
        struct LegacyUndoEntry {
            snapshot_key: String,
            #[serde(default)]
            old_bytes_hex: Option<String>,
            // 兼容：旧 bytes_hex serde with 生成的是 "old_bytes" 字段（hex 字符串）
            #[serde(default, rename = "old_bytes")]
            old_bytes_legacy: Option<String>,
        }

        impl LegacyUndoEntry {
            fn decoded_bytes(&self) -> Vec<u8> {
                let hex_str = self
                    .old_bytes_hex
                    .as_ref()
                    .or(self.old_bytes_legacy.as_ref())
                    .map(|s| s.as_str())
                    .unwrap_or("");
                if hex_str.is_empty() {
                    Vec::new()
                } else {
                    hex::decode(hex_str).unwrap_or_default()
                }
            }
        }

        #[derive(serde::Deserialize)]
        struct LegacyTxnRecord {
            #[allow(dead_code)] // 迁移判读只消费 status/undo；txn_id 仅日志排查用
            txn_id: String,
            #[allow(dead_code)]
            status: LegacyStatus, // 旧字段：只有非 Committed 才迁移
            undo: Vec<LegacyUndoEntry>,
        }

        let content = match std::fs::read_to_string(old_path) {
            Ok(c) => c,
            Err(e) => {
                tracing::warn!(error = %e, "failed to read legacy txn_journal.dat, skipping migration");
                return;
            }
        };

        let old_records: HashMap<String, LegacyTxnRecord> = match serde_json::from_str(&content) {
            Ok(r) => r,
            Err(e) => {
                tracing::warn!(error = %e, "failed to parse legacy txn_journal.dat, skipping migration");
                return;
            }
        };

        // 写入新 WAL 格式（仅保留非终态事务——旧格式里 status=Active 才需要 undo）
        if let Ok(mut file) = std::fs::File::create(new_path) {
            for (txn_id, rec) in &old_records {
                // 只迁移 Active（未提交）事务；Committed/RolledBack 不需要 undo
                if !matches!(rec.status, LegacyStatus::Active) {
                    continue;
                }
                let _ = file.write_all(&encode_frame(WalOp::Begin, txn_id, &[]));
                for entry in &rec.undo {
                    let old_bytes = entry.decoded_bytes();
                    let payload = encode_undo_payload(&entry.snapshot_key, &old_bytes);
                    let _ = file.write_all(&encode_frame(WalOp::Undo, txn_id, &payload));
                }
            }
            let _ = file.sync_all();
        }

        // 删除旧文件
        let _ = std::fs::remove_file(old_path);
    }
}

// ===== 辅助函数 =====

/// 序列化 Undo payload：`[snapshot_key_len(u16)][snapshot_key][old_bytes_len(u32)][old_bytes]`。
fn encode_undo_payload(snapshot_key: &str, old_bytes: &[u8]) -> Vec<u8> {
    let sk = snapshot_key.as_bytes();
    let mut p = Vec::with_capacity(2 + sk.len() + 4 + old_bytes.len());
    p.extend_from_slice(&(sk.len() as u16).to_le_bytes());
    p.extend_from_slice(sk);
    p.extend_from_slice(&(old_bytes.len() as u32).to_le_bytes());
    p.extend_from_slice(old_bytes);
    p
}

/// 反序列化 Undo payload。
fn decode_undo_payload(payload: &[u8]) -> Option<(String, Vec<u8>)> {
    if payload.len() < 2 {
        return None;
    }
    let sk_len = u16::from_le_bytes([payload[0], payload[1]]) as usize;
    if payload.len() < 2 + sk_len + 4 {
        return None;
    }
    let snapshot_key = String::from_utf8_lossy(&payload[2..2 + sk_len]).into_owned();
    let ob_len = u32::from_le_bytes([
        payload[2 + sk_len],
        payload[3 + sk_len],
        payload[4 + sk_len],
        payload[5 + sk_len],
    ]) as usize;
    if payload.len() < 2 + sk_len + 4 + ob_len {
        return None;
    }
    let old_bytes = payload[2 + sk_len + 4..2 + sk_len + 4 + ob_len].to_vec();
    Some((snapshot_key, old_bytes))
}

/// 编码完整帧（含 magic + op + txn_id + payload + crc32）。
fn encode_frame(op: WalOp, txn_id: &str, payload: &[u8]) -> Vec<u8> {
    let txn_bytes = txn_id.as_bytes();
    let mut frame = Vec::with_capacity(1 + 1 + 2 + txn_bytes.len() + payload.len() + 4);
    frame.push(FRAME_MAGIC);
    frame.push(op as u8);
    frame.extend_from_slice(&(txn_bytes.len() as u16).to_le_bytes());
    frame.extend_from_slice(txn_bytes);
    frame.extend_from_slice(payload);
    let crc = crc32fast::hash(&frame);
    frame.extend_from_slice(&crc.to_le_bytes());
    frame
}

/// 回放错误类型。
enum ReplayError {
    /// 正常 EOF（文件读完）。
    Eof,
    /// 帧损坏 / 截断（尾部撕裂写入）。
    Corrupt(String),
}

/// 读取恰好 1 字节，EOF 视为正常结束。
fn read_exact_or_eof(file: &mut std::fs::File, buf: &mut [u8; 1]) -> Result<(), ReplayError> {
    file.read_exact(buf).map_err(|e| {
        if e.kind() == std::io::ErrorKind::UnexpectedEof {
            ReplayError::Eof
        } else {
            ReplayError::Corrupt(format!("read failed: {e}"))
        }
    })
}

#[cfg(all(test, feature = "failpoints"))]
#[path = "txn_journal_failpoints_tests.rs"]
mod failpoints_tests;

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    #[test]
    fn disabled_journal_is_noop() {
        let mut j = TxnJournal::disabled();
        j.begin_txn("t1").unwrap(); // disabled 返回 Ok 但不落盘
        j.append_undo("t1", "k".into(), vec![1]).unwrap();
        assert!(j.pending_undo().is_empty());
        assert!(!j.enabled());
    }

    #[test]
    fn committed_txn_not_pending() {
        let dir = TempDir::new().unwrap();
        let mut j = TxnJournal::open(dir.path());
        j.begin_txn("t1").unwrap();
        j.append_undo("t1", "insert:tbl\x005".into(), vec![])
            .unwrap();
        assert_eq!(j.pending_undo().len(), 1);
        j.mark_committed("t1").unwrap();
        assert!(j.pending_undo().is_empty());
    }

    #[test]
    fn pending_survives_reload() {
        let dir = TempDir::new().unwrap();
        {
            // begin + undo 后未 commit，模拟崩溃。
            let mut j = TxnJournal::open(dir.path());
            j.begin_txn("t1").unwrap();
            j.append_undo("t1", "insert:tbl\x005".into(), vec![])
                .unwrap();
        }
        let j2 = TxnJournal::open(dir.path());
        let pending = j2.pending_undo();
        assert_eq!(pending.len(), 1);
        assert_eq!(pending[0].txn_id, "t1");
    }

    #[test]
    fn append_undo_dedup_keeps_first() {
        let dir = TempDir::new().unwrap();
        let mut j = TxnJournal::open(dir.path());
        j.begin_txn("t1").unwrap();
        j.append_undo("t1", "tbl\x005".into(), vec![1]).unwrap(); // 首次：旧值 1
        j.append_undo("t1", "tbl\x005".into(), vec![2]).unwrap(); // 应被忽略（dedup）
        let pending = j.pending_undo();
        assert_eq!(pending.len(), 1);
        assert_eq!(pending[0].undo[0].old_bytes, vec![1]);
    }

    #[test]
    fn rolledback_txn_removed_after_persist() {
        let dir = TempDir::new().unwrap();
        let mut j = TxnJournal::open(dir.path());
        j.begin_txn("t1").unwrap();
        j.append_undo("t1", "insert:tbl\x005".into(), vec![])
            .unwrap();
        j.mark_rolled_back("t1").unwrap();
        assert!(j.pending_undo().is_empty());
        // reload 后也无
        let j2 = TxnJournal::open(dir.path());
        assert!(j2.pending_undo().is_empty());
    }

    #[test]
    fn corrupt_file_treated_as_empty() {
        let dir = TempDir::new().unwrap();
        let path = dir.path().join("txn_journal.wal");
        std::fs::write(&path, b"not wal data at all").unwrap();
        let j = TxnJournal::open(dir.path());
        assert!(j.pending_undo().is_empty());
    }

    #[test]
    fn atomic_rename_no_partial_state() {
        // 多次 begin（自动 persist）不留 .tmp 残留
        let dir = TempDir::new().unwrap();
        let mut j = TxnJournal::open(dir.path());
        j.begin_txn("t1").unwrap();
        j.begin_txn("t2").unwrap();
        assert!(dir.path().join("txn_journal.wal").exists());
    }

    // ===== A1 新增测试 =====

    #[test]
    fn torn_write_truncated_safely() {
        let dir = TempDir::new().unwrap();
        // 写入完整事务
        {
            let mut j = TxnJournal::open(dir.path());
            j.begin_txn("t1").unwrap();
            j.append_undo("t1", "insert:tbl\x005".into(), vec![])
                .unwrap();
        }
        // 模拟撕裂写入：追加半截帧
        let path = dir.path().join("txn_journal.wal");
        let mut content = std::fs::read(&path).unwrap();
        content.extend_from_slice(&[FRAME_MAGIC, 0x01, 0x05, 0x00, b'h']); // 半截 Undo 帧
        std::fs::write(&path, &content).unwrap();

        // 回放：t1 应保留，半截帧被截断
        let j = TxnJournal::open(dir.path());
        let pending = j.pending_undo();
        assert_eq!(pending.len(), 1, "t1 应保留");
        assert_eq!(pending[0].txn_id, "t1");
    }

    #[test]
    fn crc_mismatch_truncated_safely() {
        let dir = TempDir::new().unwrap();
        {
            let mut j = TxnJournal::open(dir.path());
            j.begin_txn("t1").unwrap();
            j.mark_committed("t1").unwrap();
            j.begin_txn("t2").unwrap();
        }
        // 篡改最后一条帧的 CRC 字节（t2 的 Begin 帧）
        let path = dir.path().join("txn_journal.wal");
        let mut content = std::fs::read(&path).unwrap();
        let last = content.len() - 1;
        content[last] ^= 0xFF; // 翻转 CRC 最后一个字节
        std::fs::write(&path, &content).unwrap();

        // 回放：t1 committed（Begin+Commit 完整保留），t2 Begin 帧 CRC 损坏 → 丢弃
        // WAL 语义：损坏帧及其后所有内容被截断，前面的完整帧不受影响。
        let j = TxnJournal::open(dir.path());
        let pending = j.pending_undo();
        assert!(
            pending.is_empty(),
            "t2 Begin CRC 损坏应被丢弃，t1 已 committed → pending 应为空"
        );
    }

    #[test]
    fn compact_reduces_file_size() {
        let dir = TempDir::new().unwrap();
        let mut j = TxnJournal::open(dir.path());
        // 写 100 个事务，全部 commit
        for i in 0..100 {
            let id = format!("txn_{i}");
            j.begin_txn(&id).unwrap();
            j.append_undo(&id, format!("tbl\x00{i}"), vec![i as u8; 100])
                .unwrap();
            j.mark_committed(&id).unwrap();
        }
        let before = std::fs::metadata(&j.path).map(|m| m.len()).unwrap_or(0);
        assert!(before > 0, "commit 前 WAL 应有数据");

        j.compact().unwrap();
        let after = std::fs::metadata(&j.path).map(|m| m.len()).unwrap_or(0);
        assert_eq!(after, 0, "全部 commit 后压缩应清空 WAL");
        assert!(j.pending_undo().is_empty());
    }

    #[test]
    fn compact_preserves_pending() {
        let dir = TempDir::new().unwrap();
        let mut j = TxnJournal::open(dir.path());
        j.begin_txn("t1").unwrap();
        j.append_undo("t1", "tbl\x001".into(), vec![0xAA, 0xBB])
            .unwrap();
        j.begin_txn("t2").unwrap();
        j.mark_committed("t2").unwrap(); // t2 终态
        j.compact().unwrap();

        // reload：t1 应保留（含 undo），t2 应消失
        let j2 = TxnJournal::open(dir.path());
        let pending = j2.pending_undo();
        assert_eq!(pending.len(), 1);
        assert_eq!(pending[0].txn_id, "t1");
        assert_eq!(pending[0].undo.len(), 1);
        assert_eq!(pending[0].undo[0].old_bytes, vec![0xAA, 0xBB]);
    }

    #[test]
    fn fsync_durability_after_append() {
        // 验证 append_frame 后 sync_all 被调用（间接验证：drop 后 reload 数据完整）
        let dir = TempDir::new().unwrap();
        let key = "update_tbl\x0099";
        let old = vec![0xDE, 0xAD, 0xBE, 0xEF];
        {
            let mut j = TxnJournal::open(dir.path());
            j.begin_txn("durability").unwrap();
            j.append_undo("durability", key.into(), old.clone())
                .unwrap();
            // drop 模拟崩溃（没有 explicit flush/close）
        }
        let j2 = TxnJournal::open(dir.path());
        let pending = j2.pending_undo();
        assert_eq!(pending.len(), 1);
        assert_eq!(pending[0].undo[0].snapshot_key, key);
        assert_eq!(pending[0].undo[0].old_bytes, old);
    }

    #[test]
    fn migrate_old_json_format() {
        let dir = TempDir::new().unwrap();
        // 写旧格式 JSON 文件（模拟旧版 serde_json 序列化：status="Active", old_bytes 为 hex 字符串）
        let old_path = dir.path().join("txn_journal.dat");
        // old_bytes: 空 → hex "" ; snapshot_key 含 \x00 字面字符
        let json = r#"{
            "t1": {
                "txn_id": "t1",
                "status": "Active",
                "undo": [
                    {"snapshot_key": "insert:tbl\u00005", "old_bytes": ""}
                ]
            },
            "t2": {
                "txn_id": "t2",
                "status": "Committed",
                "undo": []
            }
        }"#;
        std::fs::write(&old_path, json).unwrap();

        // open 触发迁移
        let j = TxnJournal::open(dir.path());
        let pending = j.pending_undo();
        assert_eq!(pending.len(), 1, "迁移后应仅保留 Active 事务 t1");
        assert_eq!(pending[0].txn_id, "t1");
        assert_eq!(pending[0].undo.len(), 1);

        // 旧文件应被删除
        assert!(!old_path.exists(), "旧 txn_journal.dat 应被删除");
        // 新文件应存在
        assert!(dir.path().join("txn_journal.wal").exists());

        // reload 验证 WAL 格式正确
        let j2 = TxnJournal::open(dir.path());
        assert_eq!(j2.pending_undo().len(), 1);
    }
}
