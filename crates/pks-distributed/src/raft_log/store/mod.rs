use super::{
    FSYNC_CHANNEL_CAPACITY, FsyncRequest, RAFT_LOG_SYNC_TIMEOUT, RaftLogConfig, RaftLogStore,
};
use crate::distributed::types::RaftLogEntry;
use crate::storage::wal::{TxnId, WalEntry, WalLsn, WalOpType};
use crossbeam_channel::bounded;
use std::collections::HashMap;
use std::fs::{File, OpenOptions};
use std::io::{self, BufWriter, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::thread;
use std::time::Duration;

/// CR-2026-09-08-P2：单条 raft_log 条目（WalEntry 编码后）大小上限。
/// 读侧防御：损坏/被篡改的日志文件可声称 entry_len 高达 u32::MAX（4GB），
/// 直接 `vec![0u8; entry_len]` 会按声称长度分配内存造成 DOS；写侧对称防御：
/// 拒绝单条超限日志落盘。与仓库其他帧上限同口径
/// （bitcask frame_reader 256MB / saga journal 256MB）。
const MAX_ENTRY_LEN: usize = 256 * 1024 * 1024;

// ===== 模块拆分（2026-09-26，自原 860 行单文件按层拆出）=====
// 打开/配置
mod store_open;
// 追加/fsync 循环
mod store_append;
mod store_batch;
// 索引/快照元数据
mod store_index;
// 条目编解码
mod store_codec;

pub(crate) use store_append::*;
pub(crate) use store_batch::*;
pub(crate) use store_codec::*;
pub(crate) use store_index::*;
pub(crate) use store_open::*;

#[cfg(test)]
mod store_failpoint_tests;
