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
use std::path::PathBuf;

/// 帧魔数：每帧第一个字节，用于快速识别帧边界 + 校验。
const FRAME_MAGIC: u8 = 0x5A;
/// 压缩触发阈值（字节数）：超过此值且存在终态记录时触发段压缩。
const COMPACT_THRESHOLD: u64 = 16 * 1024 * 1024; // 16 MB

/// WAL 操作类型。
#[repr(u8)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum WalOp {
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
    /// CR-2026-09-06-C2：open 时 replay 的 IO 级失败（非尾部撕裂截断）。
    /// 尾部撕裂在 replay 内部安全截断、仍返回 Ok；只有文件打不开/读失败等
    /// IO 错误才会置位。置位后由 BitcaskBackend::open_path 拒绝启动
    /// （与 crash_recovery 的 🟠-2"拒绝带脏启动"口径对齐），不再静默降级为空日志。
    replay_error: Option<String>,
}

mod compact;
mod replay;
mod write;

mod frame;

#[cfg(all(test, feature = "failpoints"))]
#[path = "../txn_journal_failpoints_tests.rs"]
mod failpoints_tests;
#[cfg(test)]
mod tests;
// plan41 W1 差距 1：loom 确定性仿真（OCC txn_journal 状态机模型；差距 7 交叉靶场）
// 双分支：默认 std 冒烟；RUSTFLAGS="--cfg loom" 时 loom::model 枚举全交错
#[cfg(test)]
mod txn_journal_model;

