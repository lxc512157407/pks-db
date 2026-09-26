//! 事务日志打开与追加写入（begin/undo/commit/rollback 帧），自 mod.rs 1:1 下沉。

use std::collections::HashMap;
use std::io::Write;
use std::path::{Path, PathBuf};

use super::{FRAME_MAGIC, TxnJournal, TxnRecord, UndoEntry, WalOp};
use super::frame::encode_undo_payload;

impl TxnJournal {
    /// 关闭持久化（内存后端用）。所有写操作变 no-op，`recover` 返回空。
    pub(crate) fn disabled() -> Self {
        Self {
            path: PathBuf::new(),
            records: HashMap::new(),
            writer: None,
            wal_size: 0,
            enabled: false,
            replay_error: None,
        }
    }

    /// 启用持久化：回放 WAL 重建内存镜像，打开追加句柄。
    ///
    /// WAL 不存在 → 空日志（正常首启）。
    /// 尾部撕裂帧 → replay 内部安全截断到有效帧（返回 Ok）。
    /// IO 级失败（权限/磁盘错误）→ 记录 `replay_error`，由调用方决定拒绝启动
    /// （CR-C2：不再静默降级为空日志——那会丢失全部 undo 信息且幻影行永久残留）。
    /// 检测到旧格式 `txn_journal.dat`（JSON）→ 迁移到新 `.wal` 格式。
    pub(crate) fn open(dir: &Path) -> Self {
        let path = dir.join("txn_journal.wal");

        // 向后兼容：检测旧格式 txn_journal.dat
        let old_path = dir.join("txn_journal.dat");
        if old_path.exists() && !path.exists() {
            Self::migrate_old_format(&old_path, &path);
        }

        // 回放 WAL 重建内存镜像
        let (records, wal_size, replay_error) = match Self::replay(&path) {
            Ok(v) => (v.0, v.1, None),
            Err(e) => {
                tracing::error!(
                    path = %path.display(),
                    error = %e,
                    "txn_journal.wal replay failed with IO error; caller must refuse dirty start"
                );
                (HashMap::new(), 0, Some(e.to_string()))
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
            replay_error,
        }
    }

    /// open 时 replay 是否发生 IO 级失败（Some = 拒绝启动的理由）。
    pub(crate) fn replay_error(&self) -> Option<&str> {
        self.replay_error.as_deref()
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
}
