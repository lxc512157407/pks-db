//! 2PC 数据类型：操作描述 / 投票 / 决策日志（CommitLog 持久化）。

use std::fs::{File, OpenOptions};
use std::io::{BufRead, BufReader, BufWriter, Write};
use std::path::PathBuf;

use parking_lot::RwLock;

use crate::distributed::shard_router::ShardId;
use crate::error::PksResult;
use std::collections::HashMap;

// ────────────────────────────────────────────────────────────────────────────────
// 2PC 操作描述
// ────────────────────────────────────────────────────────────────────────────────

/// 单个操作的事务内描述
#[derive(Debug, Clone)]
pub struct TxnOp {
    pub table: String,
    pub key: i64,
    pub op_type: TxnOpType,
    pub values: Vec<u8>,
}

/// 操作类型
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TxnOpType {
    Insert,
    Update,
    Delete,
}

// ────────────────────────────────────────────────────────────────────────────────
// 2PC 状态
// ────────────────────────────────────────────────────────────────────────────────

/// 2PC 事务在 Coordinator 中的状态
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TwoPhaseState {
    /// 正在 Prepare 阶段（等待参与者投票）
    Preparing,
    /// 所有参与者已 ACK，已决定 Commit
    Prepared,
    /// 事务已提交
    Committed,
    /// 事务已中止
    Aborted,
}

/// 参与者的投票结果
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Vote {
    Ack,
    Nack,
    Timeout,
}

// ────────────────────────────────────────────────────────────────────────────────
// Commit Log（崩溃恢复）
// ────────────────────────────────────────────────────────────────────────────────

/// Commit Log 条目类型
#[derive(Debug, Clone, PartialEq, Eq)]
enum LogEntry {
    Prepare { txn_id: String, shard: ShardId },
    Decision { txn_id: String, committed: bool },
}

impl LogEntry {
    fn encode(&self) -> String {
        match self {
            LogEntry::Prepare { txn_id, shard } => {
                format!("PREPARE {} {}\n", txn_id, shard.0)
            }
            LogEntry::Decision { txn_id, committed } => {
                format!(
                    "DECISION {} {}\n",
                    txn_id,
                    if *committed { "COMMIT" } else { "ABORT" }
                )
            }
        }
    }

    fn decode(line: &str) -> Option<Self> {
        let parts: Vec<&str> = line.split_whitespace().collect();
        if parts.len() < 3 {
            return None;
        }
        match parts[0] {
            "PREPARE" => Some(LogEntry::Prepare {
                txn_id: parts[1].to_string(),
                shard: ShardId::new(parts[2].parse().ok()?),
            }),
            "DECISION" => {
                let committed = match *parts.get(2)? {
                    "COMMIT" => true,
                    "ABORT" => false,
                    _ => return None,
                };
                Some(LogEntry::Decision {
                    txn_id: parts[1].to_string(),
                    committed,
                })
            }
            _ => None,
        }
    }
}

/// 持久化 Commit Log（崩溃恢复用）
///
/// 文件格式：每行一条记录
/// ```text
/// PREPARE txn_123 0
/// PREPARE txn_123 1
/// DECISION txn_123 COMMIT
/// ```
pub struct CommitLog {
    path: PathBuf,
    writer: RwLock<BufWriter<File>>,
}

impl CommitLog {
    pub fn open(path: impl Into<PathBuf>) -> PksResult<Self> {
        let path = path.into();
        // 确保目录存在
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let file = OpenOptions::new().create(true).append(true).open(&path)?;
        Ok(Self {
            path,
            writer: RwLock::new(BufWriter::new(file)),
        })
    }

    /// 追加一条 Prepare 记录
    pub(super) fn log_prepare(&self, txn_id: &str, shard: ShardId) -> PksResult<()> {
        let mut writer = self.writer.write();
        writer.write_all(
            LogEntry::Prepare {
                txn_id: txn_id.to_string(),
                shard,
            }
            .encode()
            .as_bytes(),
        )?;
        writer.flush()?;
        // 🟠-1 修复：BufWriter::flush 仅推到 page cache,需 sync_all 保证落盘。
        // CommitLog 是 2PC 唯一的崩溃恢复依据;不 fsync → 断电后 find_in_doubt 漏判 → 远程参与者锁悬挂。
        writer.get_ref().sync_all()?;
        Ok(())
    }

    /// 追加一条 Decision 记录
    pub(super) fn log_decision(&self, txn_id: &str, committed: bool) -> PksResult<()> {
        let mut writer = self.writer.write();
        writer.write_all(
            LogEntry::Decision {
                txn_id: txn_id.to_string(),
                committed,
            }
            .encode()
            .as_bytes(),
        )?;
        writer.flush()?;
        // 🟠-1 修复：同上,Decision 落盘是 always-abort 恢复策略的前提。
        writer.get_ref().sync_all()?;
        Ok(())
    }

    /// 扫描所有 in-doubt 事务（有 Prepare 无 Decision）
    pub(super) fn find_in_doubt(&self) -> PksResult<Vec<String>> {
        let file = match File::open(&self.path) {
            Ok(f) => f,
            Err(_) => return Ok(Vec::new()),
        };
        let reader = BufReader::new(file);

        let mut txns: HashMap<String, bool> = HashMap::new(); // txn_id → has_decision
        for line in reader.lines() {
            let line = line?;
            if let Some(entry) = LogEntry::decode(&line) {
                match entry {
                    LogEntry::Prepare { txn_id, .. } => {
                        txns.entry(txn_id).or_insert(false);
                    }
                    LogEntry::Decision { txn_id, .. } => {
                        txns.insert(txn_id, true);
                    }
                }
            }
        }

        Ok(txns
            .into_iter()
            .filter(|(_, decided)| !*decided)
            .map(|(txn_id, _)| txn_id)
            .collect())
    }

    /// 清理指定事务的日志（恢复完成后调用）
    pub(super) fn truncate(&self, txn_id: &str) -> PksResult<()> {
        let file = match File::open(&self.path) {
            Ok(f) => f,
            Err(_) => return Ok(()),
        };
        let reader = BufReader::new(file);
        let mut kept = Vec::new();
        for line in reader.lines() {
            let line = line?;
            if let Some(entry) = LogEntry::decode(&line) {
                let keep = match &entry {
                    LogEntry::Prepare { txn_id: tid, .. }
                    | LogEntry::Decision { txn_id: tid, .. } => tid != txn_id,
                };
                if keep {
                    kept.push(entry.encode());
                }
            }
        }
        let mut writer = self.writer.write();
        *writer = BufWriter::new(File::create(&self.path)?);
        for entry in kept {
            writer.write_all(entry.as_bytes())?;
        }
        writer.flush()?;
        // 🔴-17.1 修复：flush 仅推 page cache，truncate 重写 CommitLog 后必须 sync_all 落盘。
        // 否则断电后 CommitLog 截断/损坏 → find_in_doubt 误判 → 远程参与者锁悬挂。
        writer.get_ref().sync_all()?;
        Ok(())
    }
}

#[cfg(test)]
mod coverage_tests {
    //! plan41 批 16：two_phase/types.rs 首覆盖——CommitLog 崩溃恢复语义
    //! （in-doubt 判定 / truncate 重写 / 畸形行容错）+ LogEntry 编解码往返。

    use super::*;

    #[test]
    fn commit_log_in_doubt_detection() {
        let dir = tempfile::tempdir().unwrap();
        let log = CommitLog::open(dir.path().join("c.log")).unwrap();

        // txn-a: Prepare 无 Decision → in-doubt
        log.log_prepare("txn-a", ShardId::new(0)).unwrap();
        // txn-b: Prepare + Commit → 已决
        log.log_prepare("txn-b", ShardId::new(1)).unwrap();
        log.log_decision("txn-b", true).unwrap();
        // txn-c: Prepare + Abort → 已决
        log.log_prepare("txn-c", ShardId::new(2)).unwrap();
        log.log_decision("txn-c", false).unwrap();

        let in_doubt = log.find_in_doubt().unwrap();
        assert_eq!(in_doubt, vec!["txn-a".to_string()], "只有 txn-a 是 in-doubt");
    }

    #[test]
    fn commit_log_empty_file_no_in_doubt() {
        let dir = tempfile::tempdir().unwrap();
        // 只 open 不写任何记录
        let log = CommitLog::open(dir.path().join("empty.log")).unwrap();
        assert!(log.find_in_doubt().unwrap().is_empty(), "空日志无 in-doubt");
    }

    #[test]
    fn commit_log_truncate_removes_txn_only() {
        let dir = tempfile::tempdir().unwrap();
        let log = CommitLog::open(dir.path().join("c.log")).unwrap();

        log.log_prepare("txn-1", ShardId::new(0)).unwrap();
        log.log_decision("txn-1", true).unwrap();
        log.log_prepare("txn-2", ShardId::new(1)).unwrap();

        // 清理 txn-1（恢复完成后）
        log.truncate("txn-1").unwrap();

        // txn-1 记录被清除，txn-2 仍在
        let in_doubt = log.find_in_doubt().unwrap();
        assert_eq!(in_doubt, vec!["txn-2".to_string()], "truncate 只清目标事务");

        // 再清理 txn-2 → 空
        log.truncate("txn-2").unwrap();
        assert!(log.find_in_doubt().unwrap().is_empty());
    }

    #[test]
    fn commit_log_truncate_nonexistent_txn_noop() {
        let dir = tempfile::tempdir().unwrap();
        let log = CommitLog::open(dir.path().join("c.log")).unwrap();
        log.log_prepare("txn-1", ShardId::new(0)).unwrap();
        // 清理不存在的事务 → 无操作不 panic
        log.truncate("ghost").unwrap();
        let in_doubt = log.find_in_doubt().unwrap();
        assert_eq!(in_doubt, vec!["txn-1".to_string()]);
    }

    #[test]
    fn commit_log_malformed_lines_tolerated() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("c.log");
        let log = CommitLog::open(&path).unwrap();
        log.log_prepare("txn-good", ShardId::new(0)).unwrap();
        drop(log); // 释放句柄

        // 追加畸形行（损坏模拟）：字段不足 / 未知 tag / 非法 shard id / 非法决策词
        let mut f = std::fs::OpenOptions::new().append(true).open(&path).unwrap();
        use std::io::Write;
        writeln!(f, "GARBAGE").unwrap();
        writeln!(f, "PREPARE only-two-fields").unwrap();
        writeln!(f, "PREPARE txn-x not-a-number").unwrap();
        writeln!(f, "DECISION txn-y NOT_A_WORD").unwrap();
        drop(f);

        // 重开（Follower 崩溃恢复路径）：畸形行被跳过，好记录照常解析
        let log = CommitLog::open(&path).unwrap();
        let in_doubt = log.find_in_doubt().unwrap();
        assert_eq!(in_doubt, vec!["txn-good".to_string()], "畸形行跳过、好记录保留");
    }

    #[test]
    fn commit_log_decision_overrides_prepare_state() {
        let dir = tempfile::tempdir().unwrap();
        let log = CommitLog::open(dir.path().join("c.log")).unwrap();

        // 同一 txn 多次 Prepare（多 shard 参与者）+ 一次 Decision
        log.log_prepare("txn-m", ShardId::new(0)).unwrap();
        log.log_prepare("txn-m", ShardId::new(3)).unwrap();
        log.log_prepare("txn-m", ShardId::new(7)).unwrap();
        log.log_decision("txn-m", true).unwrap();

        // Decision 语义覆盖：多 Prepare 不影响已决判定
        assert!(log.find_in_doubt().unwrap().is_empty());
    }

    #[test]
    fn log_entry_encode_decode_roundtrip() {
        // Prepare 往返
        let p = LogEntry::Prepare {
            txn_id: "t-1".into(),
            shard: ShardId::new(42),
        };
        let line = p.encode();
        assert!(line.starts_with("PREPARE t-1 42"));
        assert_eq!(LogEntry::decode(line.trim()), Some(p));

        // Decision 双形态往返
        let d_commit = LogEntry::Decision {
            txn_id: "t-2".into(),
            committed: true,
        };
        assert_eq!(
            LogEntry::decode(d_commit.encode().trim()),
            Some(d_commit)
        );
        let d_abort = LogEntry::Decision {
            txn_id: "t-3".into(),
            committed: false,
        };
        assert_eq!(LogEntry::decode(d_abort.encode().trim()), Some(d_abort));
    }

    #[test]
    fn log_entry_decode_rejects_malformed() {
        // 空行 / 字段不足 / 未知 tag / 非法数字 / 非法决策词
        assert_eq!(LogEntry::decode(""), None);
        assert_eq!(LogEntry::decode("PREPARE t1"), None);
        assert_eq!(LogEntry::decode("UNKNOWN a b"), None);
        assert_eq!(LogEntry::decode("PREPARE t1 xyz"), None);
        assert_eq!(LogEntry::decode("DECISION t1 MAYBE"), None);
    }

    #[test]
    fn commit_log_open_creates_parent_dirs() {
        let dir = tempfile::tempdir().unwrap();
        // 嵌套目录不存在 → open 应自动创建
        let path = dir.path().join("a/b/c/commit.log");
        let log = CommitLog::open(&path).unwrap();
        log.log_prepare("txn-p", ShardId::new(0)).unwrap();
        assert!(path.exists(), "父目录自动创建且文件落盘");
    }
}
