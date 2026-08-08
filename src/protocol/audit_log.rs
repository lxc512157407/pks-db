//! DSQP v1.5 审计日志 (§10.3.6)
//!
//! 所有写操作（insert/update/delete/actuate）必须记录审计 trail，
//! 含操作者、时间、操作类型、表名、过滤条件、结果、影响行数。
//!
//! # 实现：内置审计表 `__audit_log`（v2）
//!
//! 审计记录存于一张内置系统表 [`crate::protocol::audit_table::SYS_AUDIT_LOG`]，
//! 与普通用户表走完全一致的存储路径（Bitcask journal 内存 buffer + 阈值刷盘
//! + 崩溃重放），从而：
//! - 重启后审计记录持久留存
//! - 可经 DSQP `SELECT` / MCP `pks://audit` / HTTP `GET /api/audit` 查询
//! - 天然享有冷热区（内存热区 + 磁盘冷区），无需额外持久化代码
//! - 通过 [`crate::protocol::system_tables`] 不可变表保护，只增不删不改
//!
//! # 异步写入
//!
//! 审计写入走 channel + 后台线程批量落表（仿 `storage::wal::GroupCommitWal`），
//! 业务线程的 `audit()` 调用仅为 O(1) 的 channel send，不阻塞、不抢 journal 锁。
//! 进程崩溃时 channel 内未消费条目会丢失（审计 fail-open 语义，可接受）。
//!
//! # 失败策略：全部 fail-open
//!
//! 审计是旁路记录，业务操作已落盘后审计失败不应让已提交操作"看起来失败"
//! 导致客户端误重试。故所有审计写入失败（channel 满、落表失败）仅 `tracing::warn`，
//! 不向调用方返回错误，不阻断业务。

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};
use std::sync::{Arc, Weak};
use std::thread;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::error::PksResult;
use crate::protocol::audit_table::{self, SYS_AUDIT_LOG, fields};
use crate::storage::pks_backend::{CompactValue, Row, StorageBackend};

/// 后台 writer 攒批阈值：达到此条数立即 flush（兼顾延迟与吞吐）。
const AUDIT_FLUSH_BATCH: usize = 64;
/// 后台 writer 攒批超时：超过此时长无论攒够几条都 flush（保证低延迟）。
const AUDIT_FLUSH_TIMEOUT: Duration = Duration::from_millis(500);
/// channel 容量：足够吸收突发，并在落表落后时背压限流（仿 WAL 的 10000）。
const AUDIT_CHANNEL_CAPACITY: usize = 10000;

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
    last_hash: Arc<std::sync::Mutex<[u8; 32]>>,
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
            last_hash: Arc::new(std::sync::Mutex::new([0u8; 32])),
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
        // 1. 建表（幂等）——绕开 PksDb::create_table 避免审计循环
        audit_table::ensure_audit_log_table(&storage, entity_graph, relation_graph)?;

        // 2. 恢复自增 key + SM3 链 last_hash：扫描表内已有记录
        match storage.scan(SYS_AUDIT_LOG) {
            Ok(rows) => {
                let max_key = rows.iter().map(|r| r.key).max().unwrap_or(0);
                self.next_key
                    .store(max_key.saturating_add(1), Ordering::SeqCst);
                // 恢复 SM3 链：取最后一条记录的 prev_hash 作为续链游标。
                // 按 key 降序找第一条有 prev_hash 的记录（迁移期旧数据可能 None）。
                let mut sorted = rows;
                sorted.sort_unstable_by(|a, b| b.key.cmp(&a.key));
                if let Some(last) = sorted.first() {
                    if let Some(h) = row_to_entry(last.clone()) {
                        if let Some(hex) = &h.prev_hash {
                            if let Ok(bytes) = hex_to_bytes32(hex) {
                                *self.last_hash.lock().unwrap() = bytes;
                            }
                        }
                    }
                }
            }
            Err(e) => {
                tracing::warn!(error = %e, "审计表扫描失败恢复 next_key/last_hash，从零开始");
            }
        }

        // 3. 启动后台 writer 线程
        let (tx, rx) =
            crossbeam_channel::bounded::<AuditEntryWithKey>(AUDIT_CHANNEL_CAPACITY);
        let shutdown = Arc::new(AtomicBool::new(false));
        let shutdown_for_thread = Arc::clone(&shutdown);
        let storage_for_thread: Arc<dyn StorageBackend> = Arc::clone(&storage);
        let last_hash_for_thread = Arc::clone(&self.last_hash);
        let handle = thread::Builder::new()
            .name("pks-audit-writer".to_string())
            .spawn(move || {
                Self::writer_loop(rx, storage_for_thread, shutdown_for_thread, last_hash_for_thread);
            })
            .map_err(|e| {
                crate::error::PksError::Internal(format!("启动审计 writer 线程失败: {e}"))
            })?;

        // 关闭旧 writer（幂等重入场景）
        self.shutdown_writer();

        self.storage = Some(Arc::downgrade(&storage));
        self.writer_tx = Some(tx);
        self.writer_handle = Some(handle);
        self.shutdown = shutdown;
        Ok(())
    }

    /// 后台 writer 主循环：recv_timeout 攒批 → insert_many_binary 落表（fail-open）。
    fn writer_loop(
        rx: crossbeam_channel::Receiver<AuditEntryWithKey>,
        storage: Arc<dyn StorageBackend>,
        shutdown: Arc<AtomicBool>,
        last_hash: Arc<std::sync::Mutex<[u8; 32]>>,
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
        last_hash: &Arc<std::sync::Mutex<[u8; 32]>>,
    ) {
        if batch.is_empty() {
            return;
        }
        // 按 key 升序，保证哈希链顺序 = 写入时序
        batch.sort_unstable_by(|a, b| a.key.cmp(&b.key));
        // 逐条链式计算 SM3
        {
            let mut prev = last_hash.lock().unwrap();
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
        rows.sort_unstable_by(|a, b| b.key.cmp(&a.key));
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
        let mut rows = storage
            .scan(SYS_AUDIT_LOG)
            .map_err(|e| format!("审计表扫描失败: {e}"))?;
        rows.sort_unstable_by(|a, b| a.key.cmp(&b.key));
        let mut prev: [u8; 32] = [0u8; 32];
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
                        format!("key={} 的 prev_hash 不是合法 hex: {}", row.key, hex)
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
        Ok(())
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
    let mut get = |name: &str| -> Option<&CompactValue> {
        names
            .iter()
            .position(|n| n == name)
            .and_then(|i| vals.get(i))
    };
    let timestamp = get(fields::TIMESTAMP)?.as_str()?.to_string();
    let agent_id = get(fields::AGENT_ID)?.as_str()?.to_string();
    let operation = get(fields::OPERATION)?.as_str()?.to_string();
    let table = get(fields::TABLE)?.as_str()?.to_string();
    let filters = get(fields::FILTERS)
        .map(|v| v.to_json_value())
        .unwrap_or(Value::Null);
    let result = get(fields::RESULT)?.as_str()?.to_string();
    let rows_affected =
        get(fields::ROWS_AFFECTED).and_then(|v| v.as_i64()).unwrap_or(0) as u64;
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
            let val = v.to_json_value();
            if val.is_null() {
                None
            } else {
                Some(val)
            }
        }
    });
    // 向后兼容：旧数据无 old_value/new_value 字段，默认视为 None
    let old_value = get(fields::OLD_VALUE)
        .and_then(|v| if v.is_null() { None } else { Some(v.to_json_value()) });
    let new_value = get(fields::NEW_VALUE)
        .and_then(|v| if v.is_null() { None } else { Some(v.to_json_value()) });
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
    let (year, month, day, hour, minute, second) =
        super::audit_log_helpers::unix_to_utc(secs);
    format!(
        "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}.{:03}Z",
        year, month, day, hour, minute, second, millis
    )
}

// D1：生产路径审计管理器已实例化（DsqpExecutor.audit_manager，消除多实例审计串扰）。
// 下列全局 free fn 保留为**测试兼容 shim**（委托静态降级 AuditLogManager），仅供遗留
// 单实例测试使用；生产代码已全部改走 `self.{executor.}audit_manager.<method>()`。
static GLOBAL_AUDIT_MANAGER: once_cell::sync::Lazy<AuditLogManager> =
    once_cell::sync::Lazy::new(AuditLogManager::new);

/// 记录审计日志（测试兼容 shim，委托全局降级实例；生产用 executor.audit_manager）。
///
/// 降级模式无 storage，audit 仅打日志不落表。遗留测试若断言"查到记录"需改用真实 PksDb。
pub fn audit(agent_id: &str, input: AuditInput) {
    let _ = GLOBAL_AUDIT_MANAGER.audit(agent_id, input);
}

/// 查询审计日志（测试兼容 shim，降级模式下返回空 vec）。
pub fn query_audit_log(limit: usize, table_filter: Option<&str>) -> Vec<AuditEntry> {
    GLOBAL_AUDIT_MANAGER.query_audit_log(limit, table_filter)
}

/// 审计日志总条数（测试兼容 shim，降级模式下返回 0）。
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
}
