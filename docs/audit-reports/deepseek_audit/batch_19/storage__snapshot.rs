//! 存储快照占位结构。
//!
//! `lsn` 为 AS OF / Flashback 查询预留，不在 Plan 5 实现具体回溯逻辑。

/// 存储快照元信息。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Snapshot {
    /// 快照关联的 WAL LSN；`None` 表示当前快照未绑定日志位置。
    pub lsn: Option<u64>,
}
