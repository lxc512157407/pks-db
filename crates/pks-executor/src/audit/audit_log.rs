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
struct AuditEntryWithKey {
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

impl Default for AuditLogManager {
    fn default() -> Self {
        Self::new()
    }
}

impl AuditLogManager {
    /// 创建降级模式的管理器（无 storage，audit 仅打日志）。
    ///
    /// 仅供测试 shim 或 attach_storage 尚未调用时使用。生产路径会随后调
    /// [`attach_storage`](Self::attach_storage) 绑定真实 storage。
    pub fn new() -> Self {
        Self {
            storage: None,
            next_key: AtomicI64::new(1),
            writer_tx: None,
            writer_handle: None,
            shutdown: Arc::new(AtomicBool::new(false)),
            last_hash: Arc::new(parking_lot::Mutex::new([0u8; 32])),
            head_hash: Arc::new(parking_lot::Mutex::new([0u8; 32])),
            gc_handle: None,
            gc_shutdown: Arc::new(AtomicBool::new(false)),
        }
    }

    /// 兼容旧 API：从 AuditConfig 创建。
    ///
    /// v2 起 audit 表持久化由 storage 层统一负责，不再使用独立 JSONL 文件，
    /// 故 `dir` / `fsync_interval_secs` 已废弃（保留字段做配置向后兼容，不再生效）。
    /// `enabled` 语义仍保留：仅当为 true 且后续 `attach_storage` 成功时才真正落表。
    ///
    /// 返回的 manager 处于降级模式，需在 PksDb 构造时调 `attach_storage` 绑定 storage。
    pub fn from_config(_config: &crate::config::AuditConfig) -> PksResult<Self> {
        Ok(Self::new())
    }

    /// 从 AuditConfig 提取 retention 配置（retention_days > 0 时返回 Some）。
    pub fn retention_from_config(config: &crate::config::AuditConfig) -> Option<RetentionConfig> {
        // 两阈值全 0 = 不启用 GC（历史行为）。任一 >0 即启用线程——
        // max_entries 单独 >0 也生效（嵌入式条数上限场景，见
        // docs/reports/soak-dual-baseline-20260901.md §五 P0-③）。
        if config.retention_days == 0 && config.max_entries == 0 {
            // plan45 S1：双 0 = 审计热表无限累积（v6 soak 死因的默认面；访问
            // 记录与审计同池同界，量级更大——每请求一条含读/失败）。保留
            // "全量保留"合规语义不打断行为，但显式 WARN——夜巡 transcript
            // 是事实源，长驻场景缺 GC 必在死前被看见。
            tracing::warn!(
                "审计 GC 未配置（retention_days=0, max_entries=0）：审计热表（含访问记录，\
                 同池）将无限累积。定价参考 ~0.11MB/条（10000 条≈1.1GB）。长驻场景建议\
                 pks.toml 配置任一阈值 >0；合规要求全量保留则忽略本警告"
            );
            return None;
        }
        Some(RetentionConfig {
            retention_days: config.retention_days,
            max_entries: config.max_entries,
            archive_dir: config.archive_dir.clone(),
            gc_interval_secs: config.gc_interval_secs,
            gc_check_interval_secs: config.gc_check_interval_secs,
            gc_trigger_ratio: config.gc_trigger_ratio,
            gc_low_watermark_ratio: config.gc_low_watermark_ratio,
            channel_capacity: config.channel_capacity,
        })
    }

    /// 绑定 storage 并启动后台 writer：建表 + 启线程。
    ///
    /// 传入 `entity_graph` / `relation_graph` 以注册审计表 schema（使 DSQP Select /
    /// DataFusion 能发现该表）。由 PksDb 在 executor 构造后调用一次。
    ///
    /// 幂等：重复调用会先关闭旧 writer 再重建（仅测试场景会命中）。
    /// fail-open：建表失败仅返回 Err，调用方降级为纯日志模式。
    pub fn attach_storage(
        &mut self,
        storage: Arc<dyn StorageBackend>,
        entity_graph: &dashmap::DashMap<String, crate::entity::EntityDef>,
        relation_graph: &Arc<crate::entity::RelationGraph>,
    ) -> PksResult<()> {
        self.attach_storage_with_retention(storage, entity_graph, relation_graph, None)
    }

    /// 仅建表绑定 storage，**不启动 writer/GC**（audit.enabled=false 档）。
    ///
    /// P0-②（soak 双基线报告 §五）：表仍建（schema 对 DSQP/DataFusion 可见，
    /// 查询不报"表不存在"），但 writer_tx=None——record_* 走既有纯日志降级
    /// 路径，审计条目不进内存表。storage 弱引用仍绑定（purge 等管理面可用）。
    pub fn attach_storage_schema_only(
        &mut self,
        storage: Arc<dyn StorageBackend>,
        entity_graph: &dashmap::DashMap<String, crate::entity::EntityDef>,
        relation_graph: &Arc<crate::entity::RelationGraph>,
    ) -> PksResult<()> {
        audit_table::ensure_audit_log_table(&storage, entity_graph, relation_graph)?;
        // 关闭可能存在的旧 writer（幂等重入场景——schema_only 语义是关闭写入）
        self.shutdown_writer();
        self.storage = Some(Arc::downgrade(&storage));
        Ok(())
    }

    /// 绑定 storage + 可选 retention GC 线程。
    ///
    /// `retention` 为 Some 时：恢复 head_hash + 启动 retention GC 后台线程。
    pub fn attach_storage_with_retention(
        &mut self,
        storage: Arc<dyn StorageBackend>,
        entity_graph: &dashmap::DashMap<String, crate::entity::EntityDef>,
        relation_graph: &Arc<crate::entity::RelationGraph>,
        retention: Option<RetentionConfig>,
    ) -> PksResult<()> {        // 1. 建表（幂等）——绕开 PksDb::create_table 避免审计循环
        audit_table::ensure_audit_log_table(&storage, entity_graph, relation_graph)?;

        // 2. 恢复自增 key + SM3 链 last_hash：扫描表内已有记录
        // 🔴-4 修复（batch 12 审计）：全表 scan 改为 range scan(start=0, end=i64::MAX)。
        // 原 scan() 返回全量行到内存，仅为了取 max_key + 最后一条的 prev_hash，
        // 审计表增长时内存/CPU 开销无界。range scan 让后端只扫描 key 维度，
        // 不携带 values，显著降低恢复阶段开销。
        let max_key = match storage.scan_range(SYS_AUDIT_LOG, 0, i64::MAX) {
            Ok(rows) => rows.iter().map(|r| r.key).max().unwrap_or(0),
            Err(e) => {
                tracing::warn!(error = %e, "审计表 range scan 失败恢复 next_key，从零开始");
                0
            }
        };
        self.next_key
            .store(max_key.saturating_add(1), Ordering::SeqCst);
        // 恢复 last_hash：取 key 最大那条的 prev_hash（若存在）。
        // 仅需最后一条，不再排序全量行。
        if max_key > 0
            && let Ok(Some(last)) = storage.get(SYS_AUDIT_LOG, max_key)
        {
            // storage.get 返回 Arc<Row>，row_to_entry 消费 Row，需解引用克隆。
            if let Some(h) = row_to_entry((*last).clone())
                && let Some(hex) = &h.prev_hash
                && let Ok(bytes) = hex_to_bytes32(hex)
            {
                *self.last_hash.lock() = bytes;
            }
        }

        // 2b. 恢复 head_hash（retention GC 的链首锚点）
        if let Some(ref rcfg) = retention {
            *self.head_hash.lock() = load_head_hash(&rcfg.archive_dir);
        }

        // 3. 启动后台 writer 线程（channel 容量可由 retention 配置携带，
        //    0 = 内置默认；新旧调用方（attach_storage 无 retention）不受影响）
        let capacity = retention
            .as_ref()
            .map(|r| r.channel_capacity as usize)
            .filter(|c| *c > 0)
            .unwrap_or(AUDIT_CHANNEL_CAPACITY);
        let (tx, rx) = crossbeam_channel::bounded::<AuditEntryWithKey>(capacity);
        let shutdown = Arc::new(AtomicBool::new(false));
        let shutdown_for_thread = Arc::clone(&shutdown);
        let storage_for_thread: Arc<dyn StorageBackend> = Arc::clone(&storage);
        let last_hash_for_thread = Arc::clone(&self.last_hash);
        let handle = thread::Builder::new()
            .name("pks-audit-writer".to_string())
            .spawn(move || {
                Self::writer_loop(
                    rx,
                    storage_for_thread,
                    shutdown_for_thread,
                    last_hash_for_thread,
                );
            })
            .map_err(|e| {
                crate::error::PksError::Internal(format!("failed to start audit writer thread: {e}"))
            })?;

        // 关闭旧 writer（幂等重入场景）
        self.shutdown_writer();

        self.storage = Some(Arc::downgrade(&storage));
        self.writer_tx = Some(tx);
        self.writer_handle = Some(handle);
        self.shutdown = shutdown;

        // 4. 启动 retention GC 线程（如配置了 retention_days > 0）
        if let Some(rcfg) = retention {
            self.start_retention_gc(rcfg, storage);
        }
        Ok(())
    }

    /// 后台 writer 主循环：recv_timeout 攒批 → insert_many_binary 落表（fail-open）。
    fn writer_loop(
        rx: crossbeam_channel::Receiver<AuditEntryWithKey>,
        storage: Arc<dyn StorageBackend>,
        shutdown: Arc<AtomicBool>,
        last_hash: Arc<parking_lot::Mutex<[u8; 32]>>,
    ) {
        let mut batch: Vec<AuditEntryWithKey> = Vec::with_capacity(AUDIT_FLUSH_BATCH);
        loop {
            if shutdown.load(Ordering::Relaxed) {
                break;
            }
            // recv_timeout 攒批：要么超时 flush 当前少量，要么攒满批量 flush
            match rx.recv_timeout(AUDIT_FLUSH_TIMEOUT) {
                Ok(item) => {
                    batch.push(item);
                    if batch.len() >= AUDIT_FLUSH_BATCH {
                        Self::flush_batch(&storage, &mut batch, &last_hash);
                    }
                }
                Err(crossbeam_channel::RecvTimeoutError::Timeout) => {
                    if !batch.is_empty() {
                        Self::flush_batch(&storage, &mut batch, &last_hash);
                    }
                }
                Err(crossbeam_channel::RecvTimeoutError::Disconnected) => {
                    // channel 关闭（drop）：flush 残余后退出
                    if !batch.is_empty() {
                        Self::flush_batch(&storage, &mut batch, &last_hash);
                    }
                    break;
                }
            }
        }
        // 收尾 flush（优雅关闭时残余的条目）
        if !batch.is_empty() {
            Self::flush_batch(&storage, &mut batch, &last_hash);
        }
    }

    /// 把一批 AuditEntryWithKey 落入 `__audit_log` 表。fail-open：失败仅 warn。
    ///
    /// **SM3 哈希链**：按 key 升序逐条计算 `SM3(prev || canonical(entry))`，
    /// 写回 entry.prev_hash 并推进 last_hash 游标。保证链式不可篡改。
    fn flush_batch(
        storage: &Arc<dyn StorageBackend>,
        batch: &mut Vec<AuditEntryWithKey>,
        last_hash: &Arc<parking_lot::Mutex<[u8; 32]>>,
    ) {
        if batch.is_empty() {
            return;
        }
        // 按 key 升序，保证哈希链顺序 = 写入时序
        batch.sort_unstable_by_key(|a| a.key);
        // 逐条链式计算 SM3
        {
            let mut prev = last_hash.lock();
            for item in batch.iter_mut() {
                let this_hash = compute_entry_hash(&prev, &item.entry);
                item.entry.prev_hash = Some(bytes32_to_hex(&this_hash));
                *prev = this_hash;
            }
        }
        // 转 (key, Vec<CompactValue>)，字段顺序与 audit_log_entity_def 一致。
        let rows: Vec<(i64, Vec<CompactValue>)> =
            batch.drain(..).map(entry_to_row_values).collect();
        let row_refs: Vec<(i64, &[CompactValue])> =
            rows.iter().map(|(k, v)| (*k, v.as_slice())).collect();
        if let Err(e) = storage.insert_many_binary(SYS_AUDIT_LOG, &row_refs) {
            tracing::warn!(
                error = %e,
                count = row_refs.len(),
                "审计日志批量落表失败（fail-open：审计条目丢失）"
            );
        }
    }

    /// 记录审计日志（fail-open）。
    ///
    /// 构造 AuditEntry → 分配 i64 key → channel send（O(1)，满则背压阻塞但极少发生）。
    /// 任何失败（未 attach storage / channel 满 / 关闭）仅 `tracing::warn`，不返回 Err，
    /// 不阻断已提交的业务操作。
    ///
    /// 注意：key 在此分配而非 writer 线程，保证 key 单调且与 timestamp 时序一致，
    /// 查询时按 key 倒序即可拿到最新记录。
    ///
    /// # 记录类型
    ///
    /// 默认 `record_type = "audit"`（数据实际变更时记录）。
    /// 访问记录（认证前所有到达请求）用 `record_access()`。
    pub fn audit(&self, agent_id: &str, input: AuditInput) -> PksResult<()> {
        let entry = AuditEntry {
            timestamp: make_timestamp(),
            agent_id: agent_id.to_string(),
            operation: input.operation.to_string(),
            table: input.table.to_string(),
            filters: serde_json::to_value(input.filters).unwrap_or(Value::Null),
            result: input.result.to_string(),
            rows_affected: input.rows_affected,
            trace_id: input.trace_id.map(|s| s.to_string()),
            ip: input.ip.map(|s| s.to_string()),
            extend: input.extend.cloned(),
            record_type: "audit".into(),
            old_value: input.old_value.cloned(),
            new_value: input.new_value.cloned(),
            prev_hash: None, // 由 flush_batch 链式计算后填充
        };

        match &self.writer_tx {
            Some(tx) => {
                // 分配单调 key（与 timestamp 时序一致），随 entry 一起入队
                let key = self.next_key.fetch_add(1, Ordering::SeqCst);
                if tx.send(AuditEntryWithKey { key, entry }).is_err() {
                    tracing::warn!("审计 channel 已关闭，审计条目未落表（fail-open）");
                }
            }
            None => {
                // 降级模式：无 storage，仅打 debug 日志（测试 shim 场景）
                tracing::debug!(
                    agent = %entry.agent_id,
                    op = %entry.operation,
                    table = %entry.table,
                    "审计 manager 未 attach storage，审计条目仅日志（降级模式）"
                );
            }
        }
        Ok(())
    }

    /// 记录访问日志（fail-open）。
    ///
    /// 在认证**之前**调用，记录所有到达的请求（含认证失败、权限拒绝）。
    /// 等保要求：所有访问尝试必须可追溯。
    ///
    /// 与 `audit()` 的区别：
    /// - `audit()` 记"数据变更"（写操作后置，有 Old/New Value）
    /// - `record_access()` 记"访问尝试"（认证前，只有请求元数据）
    ///
    /// # 参数
    ///
    /// - `method/http_method`: 请求方法（GET/POST 等）
    /// - `path`: 请求路径（/dsqp / /sql / /mcp 等）
    /// - `agent_id`: 尝试访问的主体 ID（匿名/API Key 标识/SM9 identity）
    /// - `result`: "attempt"（尝试）/ "success"（成功）/ "auth_failed"（认证失败）/ "denied"（权限拒绝）
    pub fn record_access(
        &self,
        method: &str,
        path: &str,
        agent_id: &str,
        result: &str,
        trace_id: Option<&str>,
        ip: Option<&str>,
    ) -> PksResult<()> {
        let entry = AuditEntry {
            timestamp: make_timestamp(),
            agent_id: agent_id.to_string(),
            // 访问记录用 "access" 作为伪操作类型，实际方法/路径记在 filters
            operation: "access".into(),
            table: path.to_string(),
            filters: serde_json::json!({
                "method": method,
                "path": path,
            }),
            result: result.into(),
            rows_affected: 0,
            trace_id: trace_id.map(|s| s.to_string()),
            ip: ip.map(|s| s.to_string()),
            extend: None,
            record_type: "access".into(),
            old_value: None,
            new_value: None,
            prev_hash: None, // 由 flush_batch 链式计算后填充
        };

        match &self.writer_tx {
            Some(tx) => {
                let key = self.next_key.fetch_add(1, Ordering::SeqCst);
                if tx.send(AuditEntryWithKey { key, entry }).is_err() {
                    tracing::warn!("审计 channel 已关闭，访问记录未落表（fail-open）");
                }
            }
            None => {
                tracing::debug!(
                    agent = %entry.agent_id,
                    path = %entry.table,
                    "审计 manager 未 attach storage，访问记录仅日志（降级模式）"
                );
            }
        }
        Ok(())
    }

    /// 记录配置变更（fail-open，plan26 1.3）。
    ///
    /// 消费方：admin API `PUT /api/config` / `POST /api/config/reload`（handler 层
    /// 记录——admin 路径不在 PksHook 挂载点覆盖范围，与 F3 访问记录补齐同一
    /// 归属逻辑）。`changes` 为字段级变更数组 `[{field, old_value, new_value}]`，
    /// 由 engine 层 diff 生成后序列化传入；整批一条入表而非逐字段一条。
    /// 协议层只认 JSON，不依赖 engine 配置类型（避免 protocol → engine 反向依赖）。
    pub fn record_config_change(
        &self,
        agent_id: &str,
        changes: serde_json::Value,
        result: &str,
        ip: Option<&str>,
    ) -> PksResult<()> {
        let rows = changes.as_array().map(|a| a.len()).unwrap_or(0);
        let entry = AuditEntry {
            timestamp: make_timestamp(),
            agent_id: agent_id.to_string(),
            operation: "config_update".into(),
            table: "pks_config".into(),
            filters: serde_json::json!({ "changes": changes }),
            result: result.into(),
            rows_affected: rows as u64,
            trace_id: None,
            ip: ip.map(|s| s.to_string()),
            extend: None,
            record_type: "config_change".into(),
            old_value: None,
            new_value: None,
            prev_hash: None, // 由 flush_batch 链式计算后填充
        };
        match &self.writer_tx {
            Some(tx) => {
                let key = self.next_key.fetch_add(1, Ordering::SeqCst);
                if tx.send(AuditEntryWithKey { key, entry }).is_err() {
                    tracing::warn!("审计 channel 已关闭，配置变更记录未落表（fail-open）");
                }
            }
            None => {
                tracing::debug!(
                    agent = %entry.agent_id,
                    "审计 manager 未 attach storage，配置变更记录仅日志（降级模式）"
                );
            }
        }
        Ok(())
    }

    /// 查询审计日志（倒序，最新在前）。
    ///
    /// 从 `__audit_log` 表 scan 全部行，按 key 倒序（key 单调递增 = 写入时序）后
    /// 应用 table_filter 过滤、截断到 limit。
    pub fn query_audit_log(&self, limit: usize, table_filter: Option<&str>) -> Vec<AuditEntry> {
        let storage = match self.storage.as_ref().and_then(|w| w.upgrade()) {
            Some(s) => s,
            None => return vec![],
        };
        let mut rows = match storage.scan(SYS_AUDIT_LOG) {
            Ok(r) => r,
            Err(_) => return vec![],
        };
        // 按 key 倒序（最新在前）
        rows.sort_unstable_by_key(|r| std::cmp::Reverse(r.key));
        rows.into_iter()
            .filter(|r| match table_filter {
                Some(t) => row_field_str(r, fields::TABLE)
                    .map(|v| v == t)
                    .unwrap_or(false),
                None => true,
            })
            .take(limit)
            .filter_map(row_to_entry)
            .collect()
    }

    /// 审计日志总条数（= `__audit_log` 表行数）。
    pub fn audit_log_count(&self) -> usize {
        let storage = match self.storage.as_ref().and_then(|w| w.upgrade()) {
            Some(s) => s,
            None => return 0,
        };
        storage.scan(SYS_AUDIT_LOG).map(|r| r.len()).unwrap_or(0)
    }

    /// 校验 SM3 哈希链完整性：扫表按 key 升序，逐条重算 hash 比对存储的 prev_hash。
    ///
    /// 返回 `Ok(())` 表示链完整无篡改；`Err(String)` 描述第一个断裂点（key + 期望/实际 hash）。
    /// 迁移期旧数据（prev_hash = None）：跳过校验该条，但以其后的数据续链。
    pub fn verify_audit_chain(&self) -> Result<(), String> {
        let storage = match self.storage.as_ref().and_then(|w| w.upgrade()) {
            Some(s) => s,
            None => return Err("审计 storage 未 attach，无法校验".into()),
        };
        // 🟡-17.23 修复：原实现 scan() 全表加载到内存后排序，审计表增长时 OOM。
        // 改为按 key 范围分批 scan_range（后端已按 key 有序返回），跨批维持 prev 游标，
        // 内存占用从 O(N) 降为 O(BATCH)。链校验逻辑本身已是流式的（逐行推进 prev）。
        const BATCH: i64 = 10_000;
        // 校验起点：head_hash（retention GC 删除头部记录后的锚点）。
        // 无 retention 时为全零（从表首条记录开始校验）。
        let mut prev: [u8; 32] = *self.head_hash.lock();
        // plan41.1 R16 修复：游标原从 i64::MIN 起步、固定 +BATCH 推进——审计 key
        // 全为正数，负区间 scan_range 永远返回空（实测探针：负区间 0 行/正区间
        // 2 行），整个校验空转恒 Ok（SM3 防篡改链形同虚设）。key 由 next_key
        // 计数器分配（0 起），从 0 起扫即可全覆盖；GC 删除的头部由 head_hash
        // 锚点承担（prev 起点），无需负游标。
        let mut cursor: i64 = 0;
        loop {
            let batch_end = cursor.saturating_add(BATCH);
            let rows = storage
                .scan_range(SYS_AUDIT_LOG, cursor, batch_end)
                .map_err(|e| format!("audit log range scan failed (cursor={}): {e}", cursor))?;
            if rows.is_empty() {
                break;
            }
            let last_key = rows.last().map(|r| r.key).unwrap_or(batch_end);
            for row in &rows {
                let entry = match row_to_entry(row.clone()) {
                    Some(e) => e,
                    None => continue, // 解析失败的行跳过（不阻断校验）
                };
                let expected = compute_entry_hash(&prev, &entry);
                match &entry.prev_hash {
                    None => {
                        // 迁移期旧数据：无 hash，用它之后的链续（prev 推进为期望值）
                        prev = expected;
                    }
                    Some(hex) => {
                        let actual = hex_to_bytes32(hex).map_err(|_| {
                            format!("prev_hash of key={} is not valid hex: {}", row.key, hex)
                        })?;
                        if actual != expected {
                            return Err(format!(
                                "SM3 哈希链断裂：key={} 期望={} 实际={}",
                                row.key,
                                bytes32_to_hex(&expected),
                                bytes32_to_hex(&actual)
                            ));
                        }
                        prev = actual;
                    }
                }
            }
            // 本批不足 BATCH 条 → 已到表尾
            if (rows.len() as i64) < BATCH {
                break;
            }
            cursor = last_key.saturating_add(1);
            if cursor == i64::MAX {
                break;
            }
        }
        Ok(())
    }

    // ── retention GC：归档超期记录到 WORM 后从热表删除 ──────────────────

    /// 启动 retention GC 后台线程（仿 cold GC sleeper 模式）。
    ///
    /// 双时钟触发（2026-09-05 soak v9 优化）：快速检查时钟
    /// （`gc_check_interval_secs`，默认 60s）监视热表水位，达到提前触发线
    /// （`max_entries × gc_trigger_ratio`，默认 0.8）立即 purge，不等大周期
    /// （`gc_interval_secs`）到点——高写入速率下把热表峰值从 max_entries
    /// 压到 max_entries × ratio，削掉 (1-ratio) 的峰值内存。
    ///
    /// # Panics
    ///
    /// - 若 `storage.clone()` 失败（StorageBackend clone 实现异常）
    pub fn start_retention_gc(&mut self, cfg: RetentionConfig, storage: Arc<dyn StorageBackend>) {
        // 快速检查间隔：双时钟里的小周期（0/超大 = 不快速检查，仅到点 GC）
        let check_interval = if cfg.gc_check_interval_secs > 0 {
            Duration::from_secs(cfg.gc_check_interval_secs.min(cfg.gc_interval_secs.max(60)))
        } else {
            Duration::from_secs(u64::MAX / 2) // effectively disabled
        };
        let interval = Duration::from_secs(cfg.gc_interval_secs.max(60));
        // 提前触发线：max_entries × ratio（ratio=1.0 或 max_entries=0 → 关闭）
        let trigger_line: u64 = if cfg.max_entries > 0 && cfg.gc_trigger_ratio < 1.0 {
            ((cfg.max_entries as f64) * cfg.gc_trigger_ratio.clamp(0.0, 1.0)) as u64
        } else {
            u64::MAX // effectively disabled
        };
        let gc_shutdown = Arc::new(AtomicBool::new(false));
        let gc_shutdown_for_thread = Arc::clone(&gc_shutdown);
        let head_hash = Arc::clone(&self.head_hash);
        let weak = Arc::downgrade(&storage);
        let cfg_for_thread = cfg;

        let handle = thread::Builder::new()
            .name("pks-audit-retention-gc".to_string())
            .spawn(move || {
                let mut last_purge = std::time::Instant::now();
                loop {
                    if gc_shutdown_for_thread.load(Ordering::Relaxed) {
                        break;
                    }
                    // 双时钟取小者：快速检查时钟唤醒后判定"水位到线 or 大周期到点"
                    let sleep_for = check_interval.min(interval);
                    thread::sleep(sleep_for);
                    if gc_shutdown_for_thread.load(Ordering::Relaxed) {
                        break;
                    }
                    let Some(storage_arc) = weak.upgrade() else {
                        tracing::debug!("AuditLogManager 已释放，retention GC 线程退出");
                        return;
                    };
                    // 判定是否该 purge：大周期到点，或水位达到提前触发线
                    let due_by_time = last_purge.elapsed() >= interval;
                    let due_by_watermark = trigger_line != u64::MAX
                        && storage_arc.scan(SYS_AUDIT_LOG).map(|r| r.len() as u64).unwrap_or(0)
                            >= trigger_line;
                    if !due_by_time && !due_by_watermark {
                        continue;
                    }
                    match Self::purge_expired(&storage_arc, &cfg_for_thread, &head_hash) {
                        Ok(0) => {}
                        Ok(n) => {
                            tracing::info!(
                                purged = n,
                                trigger = if due_by_watermark { "watermark" } else { "interval" },
                                "审计 retention GC：热表瘦身完成（双时钟触发）"
                            );
                        }
                        Err(e) => {
                            tracing::warn!(error = %e, "审计 retention GC 清除失败（fail-open，下轮重试）")
                        }
                    }
                    last_purge = std::time::Instant::now();
                }
            });
        // SAFETY: thread::spawn 失败意味着系统资源耗尽，此时 panic 是唯一合理选择
        #[allow(clippy::expect_used)]
        let handle = handle.expect("审计 retention GC 线程 spawn 失败");

        // 关闭旧 GC 线程（幂等重入场景）
        self.shutdown_gc();
        self.gc_shutdown = gc_shutdown;
        self.gc_handle = Some(handle);
    }

    /// 立即执行一次 retention 清除（测试用入口；生产走 GC 线程自动触发）。
    ///
    /// 扫描审计表 → 识别超期记录 → 归档到 WORM → 删除热表记录 → 更新 head_hash。
    /// 返回被清除的记录数。
    pub fn purge_expired_now(&self, cfg: &RetentionConfig) -> PksResult<usize> {
        let storage = self
            .storage
            .as_ref()
            .and_then(|w| w.upgrade())
            .ok_or_else(|| crate::error::PksError::Internal("audit storage not attached".into()))?;
        Self::purge_expired(&storage, cfg, &self.head_hash)
    }

    /// 核心清除逻辑（可被 GC 线程和手动入口复用）。
    ///
    /// 两类清除条件（可同时生效，取并集）：
    /// - 按天：timestamp < cutoff（ISO 8601 字典序 = 时间序）
    /// - 按量：热表条数 > max_entries（FIFO——按 key 升序驱逐最老的，
    ///   仅驱到上限为止，不误删后进记录）
    ///
    /// 复杂度来自扫描+排序+过期/驱逐判定的串行清理步骤，语义上是一段流程。
    #[allow(clippy::cognitive_complexity)]
    fn purge_expired(
        storage: &Arc<dyn StorageBackend>,
        cfg: &RetentionConfig,
        head_hash: &Arc<parking_lot::Mutex<[u8; 32]>>,
    ) -> PksResult<usize> {
        // 1. 扫描全表，收集待清除记录（超期 ∪ FIFO 超量）
        let cutoff_ts = make_cutoff_timestamp(cfg.retention_days);
        let rows = storage.scan(SYS_AUDIT_LOG)?;
        let mut sorted = rows;
        sorted.sort_unstable_by_key(|a| a.key);

        // 识别超期记录：timestamp < cutoff_ts（ISO 8601 字典序 = 时间序）
        let expired: Vec<Row> = sorted
            .iter()
            .filter(|r| {
                row_field_str(r, fields::TIMESTAMP)
                    .map(|ts| ts < cutoff_ts.as_str())
                    .unwrap_or(false)
            })
            .cloned()
            .collect();

        // FIFO 驱逐目标（高低水位滞回，2026-09-05 soak v9 优化）：
        // 旧逻辑删到恰好 max_entries，导致"提前触发"在 trigger_line 处白跑
        // （此时表 < max_entries，overflow=0）。改为删到 max_entries ×
        // gc_low_watermark_ratio（默认 0.5），触发线与低水位之间留出接收窗口，
        // 水位不在触发线附近抖动、GC 不空转。低水位 clamp 到 ≤ trigger_ratio
        //（配置反序时取小者，保证删完一定低于触发线）。
        let target_entries: u64 = if cfg.max_entries > 0 {
            let low_ratio = cfg
                .gc_low_watermark_ratio
                .clamp(0.0, cfg.gc_trigger_ratio.clamp(0.0, 1.0));
            (cfg.max_entries as f64 * low_ratio) as u64
        } else {
            0
        };
        let overflow: Vec<Row> = if cfg.max_entries > 0 && sorted.len() as u64 > target_entries
        {
            let overflow_n = (sorted.len() as u64 - target_entries) as usize;
            sorted[..overflow_n.min(sorted.len())].to_vec()
        } else {
            Vec::new()
        };

        // 并集去重（两集合都按 key 升序，线性合并）
        let mut to_purge = Vec::with_capacity(expired.len() + overflow.len());
        let (mut i, mut j) = (0usize, 0usize);
        while i < expired.len() || j < overflow.len() {
            let take_expired = j >= overflow.len()
                || (i < expired.len() && expired[i].key <= overflow[j].key);
            let row = if take_expired {
                let r = expired[i].clone();
                i += 1;
                r
            } else {
                let r = overflow[j].clone();
                j += 1;
                r
            };
            if to_purge.last().map(|l: &Row| l.key != row.key).unwrap_or(true) {
                to_purge.push(row);
            }
        }

        if to_purge.is_empty() {
            return Ok(0);
        }

        // 2. 归档到 WORM 文件（保留原始 prev_hash，完整链副本）
        let archive_path = build_archive_path(&cfg.archive_dir);
        if let Some(parent) = archive_path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let mut worm_data = Vec::new();
        for row in &to_purge {
            if let Some(entry) = row_to_entry(row.clone())
                && let Ok(line) = serde_json::to_string(&entry)
            {
                worm_data.extend_from_slice(line.as_bytes());
                worm_data.push(b'\n');
            }
        }
        crate::storage::io_util::pks_sync_append(&archive_path, &worm_data)
            .map_err(|e| crate::error::PksError::Internal(format!("WORM archive write failed: {e}")))?;
        tracing::info!(
            archive = %archive_path.display(),
            count = to_purge.len(),
            "审计 retention：待清除记录已归档到 WORM（超期 ∪ FIFO 超量）"
        );

        // 3. 计算 new_head_hash（最后一条被删记录的 prev_hash）
        //    删除头部 R1..Rk 后，尾部从 R(k+1) 开始，其 prev_hash 恰好 = Hk。
        //    verify 应从 Hk 开始，故 head_hash 更新为 Hk。
        let new_head = to_purge
            .last()
            .and_then(|row| row_to_entry(row.clone()))
            .and_then(|entry| entry.prev_hash)
            .and_then(|hex| hex_to_bytes32(&hex).ok())
            .unwrap_or([0u8; 32]);

        // 4. 从热表删除（特权路径：storage 层直接 delete_binary）
        for row in &to_purge {
            if let Err(e) = storage.delete_binary(SYS_AUDIT_LOG, row.key) {
                tracing::warn!(
                    key = row.key,
                    error = %e,
                    "审计 retention：删除待清除记录失败（fail-open，跳过）"
                );
            }
        }

        // 5. 持久化 head_hash 到 .chain_head（重启恢复用）+ 更新内存
        persist_head_hash(&cfg.archive_dir, &new_head)?;
        *head_hash.lock() = new_head;

        tracing::info!(
            purged = to_purge.len(),
            "审计 retention：热表清除完成，head_hash 已更新"
        );
        Ok(to_purge.len())
    }

    /// 关闭 retention GC 线程（唤醒 + join）。
    fn shutdown_gc(&mut self) {
        if self.gc_handle.is_none() {
            return;
        }
        self.gc_shutdown.store(true, Ordering::SeqCst);
        if let Some(handle) = self.gc_handle.take() {
            let _ = handle.join();
        }
    }

    /// 关闭后台 writer（唤醒 + join），用于 drop 或重入 attach。
    fn shutdown_writer(&mut self) {
        if self.writer_handle.is_none() {
            return;
        }
        self.shutdown.store(true, Ordering::SeqCst);
        // drop sender 关闭 channel，使 writer_loop 的 recv 返回 Disconnected 后 flush 残余退出
        if let Some(tx) = self.writer_tx.take() {
            drop(tx);
        }
        if let Some(handle) = self.writer_handle.take() {
            let _ = handle.join();
        }
    }
}

impl Drop for AuditLogManager {
    fn drop(&mut self) {
        self.shutdown_writer();
        self.shutdown_gc();
    }
}

/// 把 AuditEntryWithKey 转成 (key, Vec<CompactValue>)，字段顺序与
/// [`audit_table::audit_log_entity_def`] 一致（id 在首位，值 = 存储 key）。
fn entry_to_row_values(item: AuditEntryWithKey) -> (i64, Vec<CompactValue>) {
    let AuditEntryWithKey { key, entry } = item;
    let filters = entry.filters;
    let extend = entry.extend.unwrap_or(Value::Null);
    let old_value = entry.old_value.unwrap_or(Value::Null);
    let new_value = entry.new_value.unwrap_or(Value::Null);
    let values = vec![
        // id 字段（= 存储 key）
        CompactValue::I64(key),
        CompactValue::from_json_value(Value::String(entry.timestamp)),
        CompactValue::from_json_value(Value::String(entry.agent_id)),
        CompactValue::from_json_value(Value::String(entry.operation)),
        CompactValue::from_json_value(Value::String(entry.table)),
        CompactValue::from_json_value(filters),
        CompactValue::from_json_value(Value::String(entry.result)),
        CompactValue::from_json_value(Value::Number(entry.rows_affected.into())),
        match entry.trace_id {
            Some(s) => CompactValue::from_json_value(Value::String(s)),
            None => CompactValue::Null,
        },
        match entry.ip {
            Some(s) => CompactValue::from_json_value(Value::String(s)),
            None => CompactValue::Null,
        },
        CompactValue::from_json_value(extend),
        CompactValue::from_json_value(old_value),
        CompactValue::from_json_value(new_value),
        CompactValue::from_json_value(Value::String(entry.record_type)),
        match entry.prev_hash {
            Some(s) => CompactValue::from_json_value(Value::String(s)),
            None => CompactValue::Null,
        },
    ];
    (key, values)
}

/// 从一行 Row（已含字段名）还原 AuditEntry。
fn row_to_entry(row: Row) -> Option<AuditEntry> {
    let names = row.field_names;
    let vals = row.values;
    let get = |name: &str| -> Option<&CompactValue> {
        names
            .iter()
            .position(|n| n == name)
            .and_then(|i| vals.get(i))
    };
    let timestamp = get(fields::TIMESTAMP)?.as_str()?.to_string();
    let agent_id = get(fields::AGENT_ID)?.as_str()?.to_string();
    let operation = get(fields::OPERATION)?.as_str()?.to_string();
    let table = get(fields::TABLE)?.as_str()?.to_string();
    // plan41.1 R16 修复：filters/extend/old_value/new_value 为对象/数组时，
    // entry_to_row_values 经 CompactValue::from_json_value 写入、to_json_value
    // 读回会退化为 JSON 字符串（"{}"）——哈希链对合法写入的数据必报断裂
    // （SM3 对 serde 序列化形态敏感）。读回时把字符串形态的 JSON 还原为结构化
    // 值；非 JSON 字符串保持原样。
    let json_from_compact = |v: &crate::storage::pks_backend::CompactValue| -> Value {
        match v.to_json_value() {
            Value::String(s) => serde_json::from_str(&s).unwrap_or(Value::String(s)),
            other => other,
        }
    };
    let filters = get(fields::FILTERS)
        .map(json_from_compact)
        .unwrap_or(Value::Null);
    let result = get(fields::RESULT)?.as_str()?.to_string();
    let rows_affected = get(fields::ROWS_AFFECTED)
        .and_then(|v| v.as_i64())
        .unwrap_or(0) as u64;
    let trace_id = get(fields::TRACE_ID).and_then(|v| {
        if v.is_null() {
            None
        } else {
            v.as_str().map(|s| s.to_string())
        }
    });
    let ip = get(fields::IP).and_then(|v| {
        if v.is_null() {
            None
        } else {
            v.as_str().map(|s| s.to_string())
        }
    });
    let extend = get(fields::EXTEND).and_then(|v| {
        if v.is_null() {
            None
        } else {
            let val = json_from_compact(v);
            if val.is_null() { None } else { Some(val) }
        }
    });
    // 向后兼容：旧数据无 old_value/new_value 字段，默认视为 None
    let old_value = get(fields::OLD_VALUE).and_then(|v| {
        if v.is_null() {
            None
        } else {
            Some(json_from_compact(v))
        }
    });
    let new_value = get(fields::NEW_VALUE).and_then(|v| {
        if v.is_null() {
            None
        } else {
            Some(json_from_compact(v))
        }
    });
    // 向后兼容：旧数据无 record_type 字段，默认视为 "audit"
    let record_type = get(fields::RECORD_TYPE)
        .and_then(|v| v.as_str().map(|s| s.to_string()))
        .unwrap_or_else(|| "audit".into());
    // 向后兼容：旧数据无 prev_hash 字段，默认视为 None（迁移期）
    let prev_hash = get(fields::PREV_HASH).and_then(|v| {
        if v.is_null() {
            None
        } else {
            v.as_str().map(|s| s.to_string())
        }
    });
    Some(AuditEntry {
        timestamp,
        agent_id,
        operation,
        table,
        filters,
        result,
        rows_affected,
        trace_id,
        ip,
        extend,
        record_type,
        old_value,
        new_value,
        prev_hash,
    })
}

/// 取一行中某字符串字段的值。
fn row_field_str<'a>(row: &'a Row, name: &str) -> Option<&'a str> {
    let idx = row.field_names.iter().position(|n| n == name)?;
    row.values.get(idx).and_then(|v| v.as_str())
}

// ── SM3 哈希链辅助函数 ────────────────────────────────────────────────

/// 把 [u8;32] 转成小写 hex 字符串。
fn bytes32_to_hex(bytes: &[u8; 32]) -> String {
    let mut s = String::with_capacity(64);
    for b in bytes {
        use std::fmt::Write;
        let _ = write!(s, "{:02x}", b);
    }
    s
}

/// 把 hex 字符串转回 [u8;32]。长度/字符非法返回 Err。
fn hex_to_bytes32(hex: &str) -> Result<[u8; 32], ()> {
    if hex.len() != 64 {
        return Err(());
    }
    let mut out = [0u8; 32];
    let bytes = hex.as_bytes();
    for i in 0..32 {
        let hi = hex_nibble(bytes[i * 2])?;
        let lo = hex_nibble(bytes[i * 2 + 1])?;
        out[i] = (hi << 4) | lo;
    }
    Ok(out)
}

fn hex_nibble(c: u8) -> Result<u8, ()> {
    match c {
        b'0'..=b'9' => Ok(c - b'0'),
        b'a'..=b'f' => Ok(c - b'a' + 10),
        b'A'..=b'F' => Ok(c - b'A' + 10),
        _ => Err(()),
    }
}

/// 计算一条审计记录的链式哈希：`SM3(prev_hash || canonical(entry_without_prev_hash))`。
///
/// canonical 序列化：用 serde_json 把 entry（prev_hash 置 None 后）序列成确定性 JSON。
/// 这保证：① 同一条目在任何节点算出同样的 hash；② 篡改任何字段 → hash 变 → 链断。
fn compute_entry_hash(prev: &[u8; 32], entry: &AuditEntry) -> [u8; 32] {
    // 临时克隆，置 None 避免自引用（prev_hash 不参与自己的哈希）
    let mut canonical = entry.clone();
    canonical.prev_hash = None;
    let json = serde_json::to_vec(&canonical).unwrap_or_default();
    let mut buf = Vec::with_capacity(32 + json.len());
    buf.extend_from_slice(prev);
    buf.extend_from_slice(&json);
    // crypto-gm 启用用 SM3（国密合规），关闭降级 SHA-256（同为 32 字节摘要）。
    #[cfg(feature = "crypto-gm")]
    {
        crate::crypto::sm3::Sm3Hash::hash(&buf)
    }
    #[cfg(not(feature = "crypto-gm"))]
    {
        use sha2::{Digest, Sha256};
        let mut hasher = Sha256::new();
        hasher.update(&buf);
        hasher.finalize().into()
    }
}

/// 生成 RFC 3339 / ISO 8601 UTC 时间戳（纯算术，不依赖 chrono）。
fn make_timestamp() -> String {
    let dur = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default();
    let secs = dur.as_secs();
    let millis = dur.subsec_millis();
    let (year, month, day, hour, minute, second) = super::audit_log_helpers::unix_to_utc(secs);
    format!(
        "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}.{:03}Z",
        year, month, day, hour, minute, second, millis
    )
}

// ── retention GC 辅助函数 ─────────────────────────────────────────────

/// 计算保留期截止时间戳（now - retention_days），ISO 8601 UTC 格式。
///
/// 审计 timestamp 是定宽 ISO 8601（`YYYY-MM-DDTHH:MM:SS.mmmZ`），字典序 = 时间序，
/// 故用字符串比较即可判断是否超期：`timestamp < cutoff` → 超期。
fn make_cutoff_timestamp(retention_days: u64) -> String {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default();
    let cutoff_secs = now.as_secs().saturating_sub(retention_days * 86400);
    let (year, month, day, hour, minute, second) =
        super::audit_log_helpers::unix_to_utc(cutoff_secs);
    format!(
        "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}.000Z",
        year, month, day, hour, minute, second
    )
}

/// 构建 WORM 归档文件路径：`{archive_dir}/audit_{YYYYMMDD_HHMMSS}.jsonl`。
fn build_archive_path(archive_dir: &str) -> PathBuf {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default();
    let (year, month, day, hour, minute, second) =
        super::audit_log_helpers::unix_to_utc(now.as_secs());
    let filename = format!(
        "audit_{:04}{:02}{:02}_{:02}{:02}{:02}.jsonl",
        year, month, day, hour, minute, second
    );
    PathBuf::from(archive_dir).join(filename)
}

/// 持久化 head_hash 到 `{archive_dir}/.chain_head`（原子写入 + fsync）。
fn persist_head_hash(archive_dir: &str, hash: &[u8; 32]) -> PksResult<()> {
    let path = PathBuf::from(archive_dir).join(".chain_head");
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let hex = bytes32_to_hex(hash);
    crate::storage::io_util::pks_atomic_write(&path, hex.as_bytes())
        .map_err(|e| crate::error::PksError::Internal(format!("failed to persist .chain_head: {e}")))
}

/// 从 `{archive_dir}/.chain_head` 恢复 head_hash（无文件返回全零）。
fn load_head_hash(archive_dir: &str) -> [u8; 32] {
    let path = PathBuf::from(archive_dir).join(".chain_head");
    match std::fs::read_to_string(&path) {
        Ok(hex) => hex_to_bytes32(hex.trim()).unwrap_or([0u8; 32]),
        Err(_) => [0u8; 32],
    }
}

// D1：生产路径审计管理器已实例化（DsqpExecutor.audit_manager，消除多实例审计串扰）。
// 下列全局 free fn 保留为**测试兼容 shim**（委托静态降级 AuditLogManager），仅供遗留
// 单实例测试使用；生产代码已全部改走 `self.{executor.}audit_manager.<method>()`。
//
// 🟠-17.20 修复：加 `#[cfg(test)]` 门控——原先未门控，发布二进制含完整
// AuditLogManager 全局实例（Arc/AtomicI64/Mutex/channel 基础设施），且自由函数
// `audit()` 静默丢弃审计记录（`let _ = ...`），若意外调入生产路径则审计数据丢失。
#[cfg(test)]
static GLOBAL_AUDIT_MANAGER: once_cell::sync::Lazy<AuditLogManager> =
    once_cell::sync::Lazy::new(AuditLogManager::new);

/// 记录审计日志（测试兼容 shim，委托全局降级实例；生产用 executor.audit_manager）。
///
/// 降级模式无 storage，audit 仅打日志不落表。遗留测试若断言"查到记录"需改用真实 PksDb。
#[cfg(test)]
pub fn audit(agent_id: &str, input: AuditInput) {
    let _ = GLOBAL_AUDIT_MANAGER.audit(agent_id, input);
}

/// 查询审计日志（测试兼容 shim，降级模式下返回空 vec）。
#[cfg(test)]
pub fn query_audit_log(limit: usize, table_filter: Option<&str>) -> Vec<AuditEntry> {
    GLOBAL_AUDIT_MANAGER.query_audit_log(limit, table_filter)
}

/// 审计日志总条数（测试兼容 shim，降级模式下返回 0）。
#[cfg(test)]
pub fn audit_log_count() -> usize {
    GLOBAL_AUDIT_MANAGER.audit_log_count()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[allow(dead_code)]
    fn make_entry(table: &str) -> AuditEntry {
        AuditEntry {
            timestamp: "2026-08-06T12:00:00.000Z".into(),
            agent_id: "a".into(),
            operation: "op".into(),
            table: table.into(),
            filters: Value::Null,
            result: "ok".into(),
            rows_affected: 1,
            trace_id: None,
            ip: None,
            extend: None,
            old_value: None,
            new_value: None,
            prev_hash: None,
            record_type: "audit".into(),
        }
    }

    #[test]
    fn audit_entry_serde_roundtrip_preserves_all_fields() {
        let e = AuditEntry {
            timestamp: "2026-08-06T12:00:00.000Z".into(),
            agent_id: "agent-1".into(),
            operation: "insert".into(),
            table: "users".into(),
            filters: serde_json::json!({"id": {"$eq": 1}}),
            result: "success".into(),
            rows_affected: 3,
            trace_id: Some("trace-xyz".into()),
            ip: Some("10.0.0.1".into()),
            extend: Some(serde_json::json!({"session": "abc"})),
            old_value: None,
            new_value: None,
            prev_hash: None,
            record_type: "audit".into(),
        };
        let json = serde_json::to_string(&e).unwrap();
        let back: AuditEntry = serde_json::from_str(&json).unwrap();
        assert_eq!(back.agent_id, "agent-1");
        assert_eq!(back.rows_affected, 3);
        assert_eq!(back.trace_id.as_deref(), Some("trace-xyz"));
        assert_eq!(back.extend.as_ref().unwrap()["session"], "abc");
    }

    #[test]
    fn audit_entry_extend_defaults_none_when_absent() {
        // 无 extend 字段的旧 JSON 仍能反序列化（向后兼容）
        let json = r#"{"timestamp":"t","agent_id":"a","operation":"op","table":"t","filters":null,"result":"ok","rows_affected":0}"#;
        let e: AuditEntry = serde_json::from_str(json).unwrap();
        assert!(e.extend.is_none());
    }

    #[test]
    fn degraded_manager_audit_does_not_panic() {
        let m = AuditLogManager::new();
        let filters = HashMap::new();
        // 降级模式：仅打日志，不应 panic
        m.audit(
            "test",
            AuditInput {
                operation: "insert",
                table: "users",
                filters: &filters,
                result: "success",
                rows_affected: 1,
                trace_id: None,
                ip: None,
                extend: None,
                old_value: None,
                new_value: None,
            },
        )
        .unwrap();
        // 降级模式查询返回空
        assert!(m.query_audit_log(10, None).is_empty());
        assert_eq!(m.audit_log_count(), 0);
    }

    #[test]
    fn make_timestamp_is_iso8601_utc() {
        let ts = make_timestamp();
        assert!(ts.ends_with('Z'));
        assert_eq!(ts.len(), "2026-08-06T12:00:00.000Z".len());
    }

    // ── retention GC 测试 ──────────────────────────────────────────────

    /// 测试辅助：创建内存 PaxBackend + 已 attach 的 AuditLogManager。
    pub(super) fn setup_manager_with_storage() -> (
        AuditLogManager,
        Arc<dyn StorageBackend>,
        Arc<dashmap::DashMap<String, crate::entity::EntityDef>>,
        Arc<crate::entity::RelationGraph>,
    ) {
        let storage: Arc<dyn StorageBackend> =
            Arc::new(crate::storage::pax_backend::PaxBackend::new());
        let entity_graph = Arc::new(dashmap::DashMap::new());
        let relation_graph = Arc::new(crate::entity::RelationGraph::new());
        let mut mgr = AuditLogManager::new();
        mgr.attach_storage(Arc::clone(&storage), &entity_graph, &relation_graph)
            .expect("attach_storage");
        // 等 writer 线程把建表落表
        std::thread::sleep(Duration::from_millis(200));
        (mgr, storage, entity_graph, relation_graph)
    }

    /// 测试辅助：直接通过 storage 插入带指定 timestamp 的审计行（不经 audit()）。
    /// 使用正确的 SM3 链（逐条计算），模拟真实写入。
    pub(super) fn insert_audit_rows_with_ts(
        storage: &Arc<dyn StorageBackend>,
        timestamps: &[&str],
    ) -> Vec<i64> {
        let mut keys = Vec::new();
        let mut prev: [u8; 32] = [0u8; 32];
        for (i, ts) in timestamps.iter().enumerate() {
            let key = (i + 1) as i64;
            let mut entry = AuditEntry {
                timestamp: (*ts).to_string(),
                agent_id: "test".into(),
                operation: "insert".into(),
                table: "t".into(),
                filters: Value::Null,
                result: "success".into(),
                rows_affected: 1,
                trace_id: None,
                ip: None,
                extend: None,
                old_value: None,
                new_value: None,
                prev_hash: None,
                record_type: "audit".into(),
            };
            let hash = compute_entry_hash(&prev, &entry);
            entry.prev_hash = Some(bytes32_to_hex(&hash));
            prev = hash;
            let (k, values) = entry_to_row_values(AuditEntryWithKey { key, entry });
            storage
                .insert_many_binary(SYS_AUDIT_LOG, &[(k, values.as_slice())])
                .expect("insert audit row");
            keys.push(k);
        }
        keys
    }

    #[test]
    fn test_purge_archives_to_worm() {
        let (mgr, storage, _eg, _rg) = setup_manager_with_storage();
        // 插入 5 条超期记录（30 天前）+ 3 条新记录（未来）
        let old_ts = "2020-01-01T00:00:00.000Z";
        let new_ts = "2099-12-31T23:59:59.000Z";
        let timestamps: Vec<&str> = (0..5)
            .map(|_| old_ts)
            .chain((0..3).map(|_| new_ts))
            .collect();
        insert_audit_rows_with_ts(&storage, &timestamps);
        std::thread::sleep(Duration::from_millis(100));

        let cfg = RetentionConfig {
            retention_days: 1,
            max_entries: 0, // 字段新增于 soak P0-③；0=不限，等价旧语义
            archive_dir: std::env::temp_dir()
                .join("pks_audit_test_purge")
                .to_string_lossy()
                .into_owned(),
            gc_interval_secs: 3600,
            gc_check_interval_secs: 60,
            gc_trigger_ratio: 0.8,
            gc_low_watermark_ratio: 0.5,
            channel_capacity: 1000,
        };
        let _ = std::fs::remove_dir_all(&cfg.archive_dir);

        let purged = mgr.purge_expired_now(&cfg).expect("purge");
        assert_eq!(purged, 5, "应清除 5 条超期记录");

        // 验证热表只剩 3 条
        let remaining = storage.scan(SYS_AUDIT_LOG).unwrap();
        assert_eq!(remaining.len(), 3, "热表应剩 3 条新记录");

        // 验证 WORM 文件有 5 条
        let archive_dir = std::path::Path::new(&cfg.archive_dir);
        let worm_files: Vec<_> = std::fs::read_dir(archive_dir)
            .unwrap()
            .filter_map(|e| e.ok())
            .filter(|e| e.file_name().to_string_lossy().starts_with("audit_"))
            .collect();
        assert_eq!(worm_files.len(), 1, "应生成 1 个 WORM 文件");
        let content = std::fs::read_to_string(worm_files[0].path()).unwrap();
        let lines: Vec<&str> = content.lines().filter(|l| !l.is_empty()).collect();
        assert_eq!(lines.len(), 5, "WORM 文件应有 5 条归档记录");

        let _ = std::fs::remove_dir_all(&cfg.archive_dir);
    }

    #[test]
    fn test_verify_chain_survives_purge() {
        let (mgr, storage, _eg, _rg) = setup_manager_with_storage();
        // 10 条链式记录，全部超期
        let old_ts = "2020-01-01T00:00:00.000Z";
        let timestamps: Vec<&str> = (0..10).map(|_| old_ts).collect();
        insert_audit_rows_with_ts(&storage, &timestamps);
        std::thread::sleep(Duration::from_millis(100));

        let cfg = RetentionConfig {
            retention_days: 1,
            max_entries: 0,
            archive_dir: std::env::temp_dir()
                .join("pks_audit_test_verify")
                .to_string_lossy()
                .into_owned(),
            gc_interval_secs: 3600,
            gc_check_interval_secs: 60,
            gc_trigger_ratio: 0.8,
            gc_low_watermark_ratio: 0.5,
            channel_capacity: 1000,
        };
        let _ = std::fs::remove_dir_all(&cfg.archive_dir);

        // 清除前链应完整
        assert!(mgr.verify_audit_chain().is_ok(), "清除前链应完整");

        // 清除全部 10 条（全超期）→ 热表为空
        let purged = mgr.purge_expired_now(&cfg).expect("purge");
        assert_eq!(purged, 10);
        let remaining = storage.scan(SYS_AUDIT_LOG).unwrap();
        assert_eq!(remaining.len(), 0, "热表应空");

        // 空表 verify 应 Ok（无链可断）
        assert!(mgr.verify_audit_chain().is_ok(), "空表 verify 应 Ok");

        let _ = std::fs::remove_dir_all(&cfg.archive_dir);
    }

    #[test]
    fn test_worm_preserves_original_chain() {
        let (_mgr, storage, _eg, _rg) = setup_manager_with_storage();
        let old_ts = "2020-01-01T00:00:00.000Z";
        let timestamps: Vec<&str> = vec![old_ts, old_ts, old_ts];
        insert_audit_rows_with_ts(&storage, &timestamps);
        std::thread::sleep(Duration::from_millis(100));

        let cfg = RetentionConfig {
            retention_days: 1,
            max_entries: 0,
            archive_dir: std::env::temp_dir()
                .join("pks_audit_test_worm_chain")
                .to_string_lossy()
                .into_owned(),
            gc_interval_secs: 3600,
            gc_check_interval_secs: 60,
            gc_trigger_ratio: 0.8,
            gc_low_watermark_ratio: 0.5,
            channel_capacity: 1000,
        };
        let _ = std::fs::remove_dir_all(&cfg.archive_dir);

        let mut mgr = AuditLogManager::new();
        mgr.storage = Some(Arc::downgrade(&storage));
        mgr.head_hash = Arc::new(parking_lot::Mutex::new([0u8; 32]));
        let purged = mgr.purge_expired_now(&cfg).expect("purge");
        assert_eq!(purged, 3);

        // 读 WORM 文件，验证 prev_hash 是原始链式值（非 zeros）
        let archive_dir = std::path::Path::new(&cfg.archive_dir);
        let worm_file: std::path::PathBuf = std::fs::read_dir(archive_dir)
            .unwrap()
            .filter_map(|e| e.ok())
            .find(|e| e.file_name().to_string_lossy().starts_with("audit_"))
            .map(|e| e.path())
            .unwrap();
        let content = std::fs::read_to_string(&worm_file).unwrap();
        let entries: Vec<AuditEntry> = content
            .lines()
            .filter(|l| !l.is_empty())
            .map(|l| serde_json::from_str(l).unwrap())
            .collect();
        // 第一条 prev_hash 应非 None 且非全零
        assert!(entries[0].prev_hash.is_some(), "WORM 第一条应有 prev_hash");
        let hex0 = entries[0].prev_hash.as_ref().unwrap();
        assert_ne!(hex0, &"0".repeat(64), "WORM 第一条 prev_hash 不应全零");
        // 第二条的 prev_hash 应存在（链式）
        assert!(
            entries[1].prev_hash.is_some(),
            "WORM 第二条也应有 prev_hash"
        );

        let _ = std::fs::remove_dir_all(&cfg.archive_dir);
    }

    #[test]
    fn test_head_hash_recovery() {
        let archive_dir = std::env::temp_dir()
            .join("pks_audit_test_head_recovery")
            .to_string_lossy()
            .into_owned();
        let _ = std::fs::remove_dir_all(&archive_dir);

        let (mut mgr, storage, eg, rg) = setup_manager_with_storage();
        let old_ts = "2020-01-01T00:00:00.000Z";
        let timestamps: Vec<&str> = vec![old_ts, old_ts, old_ts, old_ts, old_ts];
        insert_audit_rows_with_ts(&storage, &timestamps);
        std::thread::sleep(Duration::from_millis(100));

        let cfg = RetentionConfig {
            retention_days: 1,
            max_entries: 0,
            archive_dir: archive_dir.clone(),
            gc_interval_secs: 3600,
            gc_check_interval_secs: 60,
            gc_trigger_ratio: 0.8,
            gc_low_watermark_ratio: 0.5,
            channel_capacity: 1000,
        };

        mgr.attach_storage_with_retention(Arc::clone(&storage), &eg, &rg, Some(cfg.clone()))
            .expect("attach_with_retention");
        std::thread::sleep(Duration::from_millis(200));

        let purged = mgr.purge_expired_now(&cfg).expect("purge");
        assert_eq!(purged, 5);
        let head_after_purge = *mgr.head_hash.lock();
        assert_ne!(head_after_purge, [0u8; 32], "purge 后 head_hash 应非零");

        // 模拟重启：drop 旧 manager，新建 manager，attach 时应从 .chain_head 恢复 head_hash
        drop(mgr);
        let mut mgr2 = AuditLogManager::new();
        mgr2.attach_storage_with_retention(Arc::clone(&storage), &eg, &rg, Some(cfg.clone()))
            .expect("restart attach");
        let head_recovered = *mgr2.head_hash.lock();
        assert_eq!(
            head_recovered, head_after_purge,
            "重启后 head_hash 应从 .chain_head 恢复"
        );

        let _ = std::fs::remove_dir_all(&archive_dir);
    }

    #[test]
    fn test_retention_zero_disables_gc() {
        let mgr = AuditLogManager::new();
        // retention_days=0 → retention_from_config 返回 None → 不启动 GC 线程
        let cfg = crate::config::AuditConfig::default();
        assert_eq!(cfg.retention_days, 0, "默认 retention_days 应为 0");
        assert!(AuditLogManager::retention_from_config(&cfg).is_none());
        assert!(mgr.gc_handle.is_none(), "retention_days=0 不应有 GC 线程");
    }

    /// plan45 S1 对照面：任一阈值 >0 → Some（WARN 只在双 0 分支，行为面
    /// 双向断言——max_entries 单独生效是 soak 双基线报告 §五 P0-③ 语义）。
    #[test]
    fn test_retention_any_threshold_enables_gc() {
        let mut cfg = crate::config::AuditConfig::default();
        cfg.max_entries = 5000;
        assert!(AuditLogManager::retention_from_config(&cfg).is_some());
        let mut cfg2 = crate::config::AuditConfig::default();
        cfg2.retention_days = 7;
        assert!(AuditLogManager::retention_from_config(&cfg2).is_some());
    }

    #[test]
    fn test_no_expired_records_noop() {
        let (mgr, storage, _eg, _rg) = setup_manager_with_storage();
        // 全部新记录（未来时间戳）→ 不超期
        let new_ts = "2099-12-31T23:59:59.000Z";
        let timestamps: Vec<&str> = (0..5).map(|_| new_ts).collect();
        insert_audit_rows_with_ts(&storage, &timestamps);
        std::thread::sleep(Duration::from_millis(100));

        let cfg = RetentionConfig {
            retention_days: 1,
            max_entries: 0,
            archive_dir: std::env::temp_dir()
                .join("pks_audit_test_noop")
                .to_string_lossy()
                .into_owned(),
            gc_interval_secs: 3600,
            gc_check_interval_secs: 60,
            gc_trigger_ratio: 0.8,
            gc_low_watermark_ratio: 0.5,
            channel_capacity: 1000,
        };
        let _ = std::fs::remove_dir_all(&cfg.archive_dir);

        let purged = mgr.purge_expired_now(&cfg).expect("purge");
        assert_eq!(purged, 0, "无超期记录应返回 0");

        // 无 WORM 文件生成
        let archive_dir = std::path::Path::new(&cfg.archive_dir);
        assert!(
            !archive_dir.exists() || std::fs::read_dir(archive_dir).unwrap().count() == 0,
            "无超期记录不应生成 WORM 文件"
        );

        // 热表记录数不变
        let remaining = storage.scan(SYS_AUDIT_LOG).unwrap();
        assert_eq!(remaining.len(), 5, "热表记录不应减少");

        let _ = std::fs::remove_dir_all(&cfg.archive_dir);
    }

    /// 2026-09-05 soak v9 优化：验证高低水位滞回逻辑
    /// - 触发线 = max_entries × gc_trigger_ratio (0.8 × 3000 = 2400)
    /// - 低水位 = max_entries × gc_low_watermark_ratio (0.5 × 3000 = 1500)
    /// 插入 2500 条（超过触发线），验证 purge 后条数降到 ~1500
    #[test]
    fn test_gc_watermark_hysteresis() {
        let (mgr, storage, _eg, _rg) = setup_manager_with_storage();
        let cfg = RetentionConfig {
            retention_days: 0, // 不按天删，只按量删
            max_entries: 3000,
            archive_dir: std::env::temp_dir()
                .join("pks_audit_test_watermark")
                .to_string_lossy()
                .into_owned(),
            gc_interval_secs: 3600,
            gc_check_interval_secs: 60,
            gc_trigger_ratio: 0.8,
            gc_low_watermark_ratio: 0.5,
            channel_capacity: 1000,
        };
        let _ = std::fs::remove_dir_all(&cfg.archive_dir);

        // 插入 2500 条（超过触发线 2400）
        let ts = "2099-12-31T23:59:59.999Z";
        let timestamps: Vec<&str> = (0..2500).map(|_| ts).collect();
        insert_audit_rows_with_ts(&storage, &timestamps);
        std::thread::sleep(Duration::from_millis(200));

        // purge 前应该有 2500 条
        let before = storage.scan(SYS_AUDIT_LOG).unwrap();
        assert_eq!(before.len(), 2500, "purge 前应有 2500 条");

        // 手动触发 purge（模拟 GC 线程调用）
        let purged = mgr.purge_expired_now(&cfg).expect("purge");
        // 触发线 2400，超出部分 2500-1500=1000 条应被删除
        assert_eq!(purged, 1000, "应删除 1000 条（删到低水位 1500）");

        // purge 后应剩约 1500 条
        let after = storage.scan(SYS_AUDIT_LOG).unwrap();
        assert!(
            after.len() <= 1550 && after.len() >= 1450,
            "purge 后应在 1450~1550 区间（低水位 1500 附近），实际 {}",
            after.len()
        );

        let _ = std::fs::remove_dir_all(&cfg.archive_dir);
    }

    /// 验证 gc_trigger_ratio=1.0 时 purge 行为（直接调用 purge_expired_now，
    /// 不走 GC 线程触发逻辑——测试的是 purge 本身用低水位做目标）。
    /// max_entries=1000, low_watermark=0.5 → 目标=500，插入 900 条应删 400。
    #[test]
    fn test_gc_trigger_ratio_disabled() {
        let (mgr, storage, _eg, _rg) = setup_manager_with_storage();
        let cfg = RetentionConfig {
            retention_days: 0,
            max_entries: 1000,
            archive_dir: std::env::temp_dir()
                .join("pks_audit_test_trigger_off")
                .to_string_lossy()
                .into_owned(),
            gc_interval_secs: 3600,
            gc_check_interval_secs: 60,
            gc_trigger_ratio: 1.0, // 关闭提前触发（GC 线程层面）
            gc_low_watermark_ratio: 0.5,
            channel_capacity: 1000,
        };
        let _ = std::fs::remove_dir_all(&cfg.archive_dir);

        // 插入 900 条（max_entries=1000，低水位目标=500）
        let ts = "2099-12-31T23:59:59.999Z";
        let timestamps: Vec<&str> = (0..900).map(|_| ts).collect();
        insert_audit_rows_with_ts(&storage, &timestamps);
        std::thread::sleep(Duration::from_millis(200));

        // purge 用低水位做目标：900 - 500 = 400 条应被删除
        let purged = mgr.purge_expired_now(&cfg).expect("purge");
        assert_eq!(purged, 400, "900 条删到低水位 500，应删 400 条");

        let after = storage.scan(SYS_AUDIT_LOG).unwrap();
        assert!(
            after.len() <= 550 && after.len() >= 450,
            "purge 后应在 450~550 区间（低水位 500 附近），实际 {}",
            after.len()
        );

        let _ = std::fs::remove_dir_all(&cfg.archive_dir);
    }
}

// plan41.1 P0 批次I：record_access/config_change/query/count/verify 经真实 writer 全链路
#[cfg(test)]
#[path = "audit_log_cov_tests.rs"]
mod audit_log_cov_tests;
