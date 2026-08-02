//! Phase 4 崩溃恢复：事务撤销日志持久化模块。
//!
//! ## 背景（为何需要此模块）
//!
//! 现有事务撤销机制完全在内存中维护：`BitcaskBackend.transactions` 里每个
//! `Transaction.snapshot: HashMap<String, Vec<u8>>` 记录了「写入前旧值」，`rollback_impl`
//! 遍历该 map 还原数据。但 `engine.insert()` 是 write-through（数据落盘 journal），
//! `commit_impl` 才 `engine.flush()`。一旦崩溃：
//!   - 已落盘的 insert（含未提交事务的）会被 `recover_runtime_state` 无差别重建 →
//!     **崩溃后未提交数据成为永久脏数据（幻影行）**。
//!
//! ## 本模块做什么
//!
//! 把内存中的事务撤销信息**持久化**到 `{dir}/txn_journal.dat`，重启时据此对未达到
//! `Committed` 状态的事务执行与运行期 `rollback_impl` **完全相同**的 undo 语义：
//!   - `insert:{table}\x00{key}` → `engine.remove`（删除幻影行）
//!   - `{table}\x00{key}` + 旧字节 → `engine.insert`（恢复旧值）
//!
//! 这是「持久化运行期 undo」而非另起 ARIES，确保 undo 语义与 `rollback_impl` 一致、
//! 无第二套真相。达成 ACID 的 Atomicity（无悬挂脏数据）与现有 Isolation 承诺对齐。
//!
//! ## 持久化格式与崩溃一致性
//!
//! 采用「全量重写 + 原子换名」：每次更新写 `{name}.tmp` 再 `rename` 覆盖目标文件
//!（同一文件系统上 rename 原子）。崩溃要么读到旧版要么读到新版，无半截 JSON。
//! 用 `serde_json` + `hex`（原始字节 hex 编码，因 JSON 不能存裸字节）序列化。
//! `append` 仅在内存追加，不落盘；落盘时机由调用方决定（见 `BitcaskBackend` 的
//! commit/rollback）。
use std::collections::HashMap;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

/// hex 编解码辅助：`Vec<u8>` ↔ JSON 字符串（JSON 不能存裸字节）。
mod bytes_hex {
    use serde::{Deserializer, Serializer, de::{self, Visitor}};
    use std::fmt;

    pub(crate) fn serialize<S: Serializer>(b: &[u8], s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(&hex::encode(b))
    }

    pub(crate) fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Vec<u8>, D::Error> {
        struct V;
        impl<'de> Visitor<'de> for V {
            type Value = Vec<u8>;
            fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
                f.write_str("a hex string")
            }
            fn visit_str<E: de::Error>(self, v: &str) -> Result<Vec<u8>, E> {
                hex::decode(v).map_err(E::custom)
            }
        }
        d.deserialize_str(V)
    }
}

/// 单个 undo 条目：(snapshot_key, 旧值字节)。
///
/// `snapshot_key` 格式与 `rollback_impl` 完全一致：
///   - insert 撤销：`insert:{table}\x00{key}`，`old_bytes` 为空
///   - update/delete 撤销：`{table}\x00{key}`，`old_bytes` 为写入前旧值
#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct UndoEntry {
    pub snapshot_key: String,
    #[serde(with = "bytes_hex")]
    pub old_bytes: Vec<u8>,
}

/// 单个持久化事务记录。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct TxnRecord {
    pub txn_id: String,
    pub status: TxnDurabilityStatus,
    /// 该事务累积的 undo 条目（运行期 snapshot 的持久化镜像）。
    pub undo: Vec<UndoEntry>,
}

/// 事务持久化状态。**只有 `Committed` 才视为已完成、数据可保留**；
/// `Active` / `RolledBack`（含文件中根本找不到的事务）重启时一律按「需 undo」处理。
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
pub(crate) enum TxnDurabilityStatus {
    Active,
    Committed,
    RolledBack,
}

/// 事务撤销日志（按目录持久化）。
///
/// 内存维护 `txn_id → TxnRecord` 映射，调用方：
///   - `begin_txn`：登记 Active
///   - `append_undo`：每次写操作前记录旧值
///   - `mark_committed` / `mark_rolled_back`：终态写入 + 持久化 + GC 清理
///   - `recover`：启动时加载并返回「需 undo」的事务清单
pub(crate) struct TxnJournal {
    path: PathBuf,
    records: HashMap<String, TxnRecord>,
    /// 是否启用持久化（内存模式 / 未配置目录 → 关闭，退化为原有纯内存行为）。
    enabled: bool,
}

impl TxnJournal {
    /// 关闭持久化（内存后端用）。所有写操作变 no-op，`recover` 返回空。
    pub(crate) fn disabled() -> Self {
        Self {
            path: PathBuf::new(),
            records: HashMap::new(),
            enabled: false,
        }
    }

    /// 启用持久化：立即从 `{dir}/txn_journal.dat` 加载已有记录。
    /// 文件不存在或损坏 → 视为空日志（不阻塞启动，记录 warn）。
    pub(crate) fn open(dir: &Path) -> Self {
        let path = dir.join("txn_journal.dat");
        let records = match std::fs::read_to_string(&path) {
            Ok(content) => match serde_json::from_str::<HashMap<String, TxnRecord>>(&content) {
                Ok(r) => r,
                Err(e) => {
                    tracing::warn!(
                        path = %path.display(),
                        error = %e,
                        "txn_journal.dat 解析失败，按空日志处理（崩溃恢复可能不完整）"
                    );
                    HashMap::new()
                }
            },
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => HashMap::new(),
            Err(e) => {
                tracing::warn!(
                    path = %path.display(),
                    error = %e,
                    "txn_journal.dat 读取失败，按空日志处理"
                );
                HashMap::new()
            }
        };
        Self {
            path,
            records,
            enabled: true,
        }
    }

    pub(crate) fn enabled(&self) -> bool {
        self.enabled
    }

    /// 登记新事务为 Active 并**立即落盘**。
    ///
    /// 落盘时机至关重要：begin 必须在该事务任何数据写入之前持久化（ARIES WAL 规则），
    /// 否则崩溃后 journal 找不到该事务、其写入的幻影数据无法被 undo。
    /// 已存在则覆盖状态（保留既有 undo）。
    pub(crate) fn begin_txn(&mut self, txn_id: &str) -> std::io::Result<()> {
        if !self.enabled {
            return Ok(());
        }
        self.records.insert(
            txn_id.to_string(),
            TxnRecord {
                txn_id: txn_id.to_string(),
                status: TxnDurabilityStatus::Active,
                undo: Vec::new(),
            },
        );
        self.persist()
    }

    /// 追加一条 undo 条目并**立即落盘**。
    ///
    /// 同一 (txn, snapshot_key) 首次记录即可，与运行期 `save_to_snapshot` /
    /// `save_insert_to_snapshot` 的「首次写入」语义一致。落盘必须在 engine 写入之前
    ///（调用方 `save_*_to_snapshot` 在 engine.insert 前调用，故此处 persist 先于数据落盘），
    /// 保证崩溃后要么 journal 有 undo、要么 engine 还没该数据 —— 不会出现「有数据无 undo」。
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
            // 未登记的事务（如 autocommit 单语句，崩溃后由语句原子性兜底，无需 undo）
            return Ok(());
        };
        if rec.undo.iter().any(|e| e.snapshot_key == snapshot_key) {
            return Ok(()); // 首次记录已存在，保留最早旧值
        }
        rec.undo.push(UndoEntry {
            snapshot_key,
            old_bytes,
        });
        self.persist()
    }

    /// 标记 Committed 并持久化，随后 GC 清理该事务记录（终态，undo 不再需要）。
    pub(crate) fn mark_committed(&mut self, txn_id: &str) -> std::io::Result<()> {
        if !self.enabled {
            return Ok(());
        }
        self.records.remove(txn_id);
        self.persist()
    }

    /// 标记 RolledBack 并持久化，随后 GC 清理（运行期 rollback 已即时还原数据，
    /// 重启无需再 undo；但落盘 RolledBack 标记可防「rollback 中途崩溃」的重复 undo，
    /// 由于 undo 本身幂等——删已删 / 覆盖同值——重复也无害，故仍直接清理）。
    pub(crate) fn mark_rolled_back(&mut self, txn_id: &str) -> std::io::Result<()> {
        if !self.enabled {
            return Ok(());
        }
        self.records.remove(txn_id);
        self.persist()
    }

    /// 返回所有「需 undo」的事务（即状态非 Committed 的）。
    /// `Active` 与 `RolledBack` 都返回：前者是崩溃时的悬挂事务，后者仅在
    /// rollback 进行中崩溃才出现，幂等 undo 无害，安全起见一并处理。
    pub(crate) fn pending_undo(&self) -> Vec<&TxnRecord> {
        self.records
            .values()
            .filter(|r| r.status != TxnDurabilityStatus::Committed)
            .collect()
    }

    /// 全量重写 + 原子换名持久化。
    fn persist(&self) -> std::io::Result<()> {
        debug_assert!(self.enabled, "persist 调用时必须 enabled");
        let tmp = self.path.with_extension("dat.tmp");
        let content = serde_json::to_string(&self.records).map_err(|e| {
            std::io::Error::new(std::io::ErrorKind::InvalidData, format!("序列化 txn_journal 失败: {}", e))
        })?;
        std::fs::write(&tmp, content)?;
        std::fs::rename(&tmp, &self.path)
    }
}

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
            // begin_txn / append_undo 现在立即 persist（ARIES：undo 先于数据落盘），
            // 故无需显式 persist，drop 即模拟进程崩溃。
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
        let path = dir.path().join("txn_journal.dat");
        std::fs::write(&path, b"not json").unwrap();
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
        assert!(!dir.path().join("txn_journal.dat.tmp").exists());
        assert!(dir.path().join("txn_journal.dat").exists());
    }
}
