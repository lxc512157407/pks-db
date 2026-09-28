//! DSQP v1.5 审计日志 (§10.3.6)
//!
//! 所有写操作（insert/update/delete/actuate）必须记录审计 trail，
//! 含操作者、时间、操作类型、表名、过滤条件、结果、影响行数。
//!
//! # 实现：内置审计表 `__audit_log`（v2）
//!
//! 审计记录存于一张内置系统表 [`crate::executor::audit::audit_table::SYS_AUDIT_LOG`]，
//! 与普通用户表走完全一致的存储路径（Bitcask journal 内存 buffer + 阈值刷盘
//! + 崩溃重放），从而：
//! - 重启后审计记录持久留存
//! - 可经 DSQP `SELECT` / MCP `pks://audit` / HTTP `GET /api/audit` 查询
//! - 天然享有冷热区（内存热区 + 磁盘冷区），无需额外持久化代码
//! - 通过 [`crate::protocol::system_tables`] 不可变表保护，只增不删不改（留在 protocol：纯常量清单）
//!
//! # 异步写入
//!
//! 审计写入走 channel + 后台线程批量落表（仿 `storage::wal::GroupCommitWal`），
//! 业务线程的 `audit()` 调用仅为 O(1) 的 channel send，不阻塞、不抢 journal 锁。
//! 进程崩溃时 channel 内未消费条目会丢失（审计 fail-open 语义，可接受）。

#![allow(clippy::indexing_slicing)]
//!
//! # 失败策略：全部 fail-open
//!
//! 审计是旁路记录，业务操作已落盘后审计失败不应让已提交操作"看起来失败"
//! 导致客户端误重试。故所有审计写入失败（channel 满、落表失败）仅 `tracing::warn`，
//! 不向调用方返回错误，不阻断业务。

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};
use std::sync::{Arc, Weak};
use std::thread;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::error::PksResult;
use crate::executor::audit::audit_table::{self, SYS_AUDIT_LOG, fields};
use crate::storage::pks_backend::{CompactValue, Row, StorageBackend};

/// 后台 writer 攒批阈值：达到此条数立即 flush（兼顾延迟与吞吐）。
const AUDIT_FLUSH_BATCH: usize = 64;
/// 后台 writer 攒批超时：超过此时长无论攒够几条都 flush（保证低延迟）。
const AUDIT_FLUSH_TIMEOUT: Duration = Duration::from_millis(500);
/// channel 容量：足够吸收突发，并在落表落后时背压限流（仿 WAL 的 10000）。
/// attach_storage_with_retention 未传 channel_capacity 时使用；
/// 配置值 >0 时优先配置（新部署默认 1000，见 AuditConfig::channel_capacity 注释）。
const AUDIT_CHANNEL_CAPACITY: usize = 1000;

/// 审计日志条目（序列化进 `__audit_log` 表的一行）。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AuditEntry {
    /// ISO 8601 时间戳（UTC，`YYYY-MM-DDTHH:MM:SS.mmmZ`，纯算术生成）
    pub timestamp: String,
    /// 操作者 ID（agent_id / session_id / "system" / "migration-system"）
    pub agent_id: String,
    /// 操作类型（DSQP operation 名，如 insert/update/delete/create_table）
    pub operation: String,
    /// 目标表（DDL 用 "*"）
    pub table: String,
    /// 过滤条件（JSON），update/delete 记录原 filters
    pub filters: Value,
    /// 执行结果: "success" | "error"
    pub result: String,
    /// 影响行数
    pub rows_affected: u64,
    /// trace_id（如有）
    pub trace_id: Option<String>,
    /// 来源 IP（如有；字段已预留，调用方可选填）
    pub ip: Option<String>,
    /// 扩展字段：元数据/额外参数/会话信息/用户自定义标签等任意 JSON。
    /// 审计记录生命周期长，业务常有"想多记一点"的需求，用 JSON 兜底比加列优雅。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub extend: Option<Value>,
    /// 记录类型：`access`（访问记录，认证前记录所有到达请求）/ `audit`（审计日志，数据实际变更时）。
    ///
    /// 等保要求：所有访问尝试（含认证失败/权限拒绝）必须可追溯。
    /// 访问记录记"谁尝试访问什么"，审计日志记"什么数据被变更"。
    #[serde(default = "default_record_type")]
    pub record_type: String,
    /// 变更前旧值（INSERT 为 None，UPDATE/DELETE 为变更前行的 JSON 对象）。
    /// 用于等保审计：对比旧值/新值可追溯具体字段变更。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub old_value: Option<Value>,
    /// 变更后新值（DELETE 为 None，INSERT/UPDATE 为变更后行的 JSON 对象）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub new_value: Option<Value>,
    /// SM3 哈希链：本条目的哈希 = SM3(prev_hash || canonical(self_without_prev_hash))。
    /// `None` 表示旧数据迁移期（向后兼容）；新写入总是 Some(hex)。
    /// 作用：防篡改——任何篡改导致链断裂，`verify_audit_chain` 即可检出。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prev_hash: Option<String>,
}

/// 默认记录类型为 `audit`（向后兼容，旧数据无此字段视为审计日志）。
pub fn default_record_type() -> String {
    "audit".into()
}

/// audit 调用输入（除 agent_id 与内部计算的 timestamp 外的字段）。
pub struct AuditInput<'a> {
    pub operation: &'a str,
    pub table: &'a str,
    pub filters: &'a HashMap<String, Value>,
    pub result: &'a str,
    pub rows_affected: u64,
    pub trace_id: Option<&'a str>,
    pub ip: Option<&'a str>,
    /// 扩展字段：元数据/额外参数等任意 JSON（可选）。
    pub extend: Option<&'a Value>,
    /// 变更前旧值（INSERT 为 None，UPDATE/DELETE 为变更前行）。
    pub old_value: Option<&'a Value>,
    /// 变更后新值（DELETE 为 None，INSERT/UPDATE 为变更后行）。
    pub new_value: Option<&'a Value>,
}

/// audit() 内部传递的带 key 的审计条目（key 不进 AuditEntry 序列化契约）。
/// key 在业务线程 send 前分配（保证单调且与 timestamp 时序一致）。
struct AuditEntryWithKey  {
    key: i64,
    entry: AuditEntry,
}

/// 实例级审计日志管理器。
///
/// 持有 storage 引用 + 后台 writer 线程，把审计记录异步批量写入 `__audit_log` 表。
/// 未 attach storage 时为降级模式：`audit()` 仅打日志不落表（供遗留测试 shim）。
///
/// 线程安全：内部状态（counter）用原子操作，channel 自带并发安全，
/// 故 `AuditLogManager` 本身无需额外锁。
pub struct AuditLogManager {
    /// storage 弱引用：避免与 PksDb 形成循环 Arc（PksDb 持有 executor 持有本管理器）。
    /// attach 时设为 Some，drop 时自然失效。用 Option 是因为 ?Sized 类型
    /// 无法直接构造空 Weak。
    storage: Option<Weak<dyn StorageBackend>>,
    /// i64 自增 key 计数器（per 审计表，单表内唯一）。
    /// 重启后由 attach_storage 扫描表内最大 key 恢复，防回退覆盖。
    next_key: AtomicI64,
    /// 审计写入 channel：业务线程 send，后台线程 recv 攒批落表。
    /// 携带 key（i64 自增，在 send 前分配以保证单调与 timestamp 时序一致）。
    writer_tx: Option<crossbeam_channel::Sender<AuditEntryWithKey>>,
    /// 后台 writer 线程句柄（drop 时 join）。
    writer_handle: Option<thread::JoinHandle<()>>,
    /// 后台线程关闭标志。
    shutdown: Arc<AtomicBool>,
    /// SM3 哈希链的"上一条 hash"游标（writer 线程持续更新，verify 读取）。
    /// attach_storage 时扫表取最后一条的 hash 恢复，保证重启后链连续。
    /// 全零 = 空表/未恢复（第一条记录 hash = SM3(zeros || canonical)）。
    last_hash: Arc<parking_lot::Mutex<[u8; 32]>>,
    /// SM3 哈希链的"链首 hash"锚点（verify_audit_chain 校验起点）。
    ///
    /// 初始全零 = 从表首条记录开始校验。retention GC 删除头部旧记录后
    /// 更新为被删最后一条的 hash，使 verify 从此点开始校验，链不断裂。
    head_hash: Arc<parking_lot::Mutex<[u8; 32]>>,
    /// retention GC 线程句柄（drop 时 join）。
    gc_handle: Option<thread::JoinHandle<()>>,
    /// retention GC 线程关闭标志（独立于 writer shutdown）。
    gc_shutdown: Arc<AtomicBool>,
}

/// 审计 retention 配置（从 AuditConfig 提取，驱动 GC 线程）。
#[derive(Debug, Clone)]
pub struct RetentionConfig {
    /// 保留天数（超期记录归档到 WORM 后从热表删除）。
    pub retention_days: u64,
    /// 热表条数上限（超限按 key 升序 FIFO 驱逐，同样先归档 WORM）。
    /// 0 = 不限。
    pub max_entries: u64,
    /// WORM 归档目录。
    pub archive_dir: String,
    /// GC 轮询间隔（秒）。
    pub gc_interval_secs: u64,
    /// 快速检查间隔（秒）：水位达到提前触发线立即 purge（双时钟）。
    pub gc_check_interval_secs: u64,
    /// 提前触发系数：热表条数 ≥ max_entries × 本值即提前 purge。
    pub gc_trigger_ratio: f64,
    /// 低水位系数：FIFO 驱逐目标 = 删到 max_entries × 本值（滞回防抖动）。
    pub gc_low_watermark_ratio: f64,
    /// 审计写入 channel 容量（0 = 用内置默认 1000）。
    pub channel_capacity: u64,
}

// ===== 模块拆分（2026-09-26，自原 1782 行单文件按族拆出）=====
// 管理器构造/存储挂载
mod manager_init;
// 写入通道（writer_loop/flush_batch/audit/record_*）
mod manager_write;
// 查询与链校验
mod manager_query;
// 保留 GC 与关闭（Drop）
mod manager_gc;
// 序列化与哈希链自由函数族
mod entry_codec;

pub use entry_codec::*;
pub use manager_gc::*;
pub use manager_init::*;
pub use manager_query::*;
pub use manager_write::*;

#[cfg(test)]
mod audit_log_tests;


#[cfg(test)]
pub use audit_log_tests::{audit, audit_log_count, query_audit_log};
