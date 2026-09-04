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

// ────────────────────────────────────────────────────────────────────────────────
// 后端抽象（用于 2PC 调用参与者）
