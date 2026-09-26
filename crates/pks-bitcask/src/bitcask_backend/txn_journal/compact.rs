//! 段压缩（GC）与旧 JSON 格式迁移，自 mod.rs 1:1 下沉。

use std::collections::HashMap;
use std::io::Write;
use std::path::Path;

use super::{COMPACT_THRESHOLD, TxnJournal, WalOp};
use super::frame::{encode_frame, encode_undo_payload};

impl TxnJournal {

    /// 文件超过阈值且有终态记录时触发压缩。
    pub(crate) fn maybe_compact(&mut self) {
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
    pub(crate) fn migrate_old_format(old_path: &Path, new_path: &Path) {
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
