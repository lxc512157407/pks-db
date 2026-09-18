//! Saga 执行器（编排器）
//!
//! 职责：
//!   1. 按顺序执行 steps 中的每个 DSQP 操作
//!   2. 记录每步的执行结果
//!   3. 某步失败时，逆序查找 compensations 并执行
//!   4. 返回完整的执行报告

use super::types::SagaStepResult;
use pks_common::error::{PksError, PksResult};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::fs::OpenOptions;
use std::io::Write;
use std::path::Path;
use std::sync::Mutex;

// B44: 移除全局文件句柄缓存（🔴-18.123）。
// 原缓存按路径做 key，文件外部删除/重建后句柄指向旧 inode→写入静默丢失。
// 改为每次写操作 open/append/sync/close，保证正确性；saga journal 非高频路径，fd 开销可接受。
//
// 🔴-18.123 回归补丁：旧实现的全局缓存锁同时串行化了同进程并发 append（10 线程
// 并发写不撕裂）；删除缓存后该保护一并消失——多线程对同一 journal 交错
// write_all(4B len) + write_all(body) 会产生撕裂帧，恢复期反序列化失败。
// journal 按 instance_id 单实例独占，进程内 per-path 互斥即可恢复原子性，
// 不回退句柄缓存。
static JOURNAL_WRITE_LOCKS: Mutex<Option<HashMap<std::path::PathBuf, std::sync::Arc<Mutex<()>>>>> =
    Mutex::new(None);

/// 获取（惰性创建）指定 journal 路径的进程内写互斥锁
fn journal_write_lock(journal_path: &Path) -> std::sync::Arc<Mutex<()>> {
    // 键身份稳定性：不能直接 canonicalize(journal_path)——首次写入时文件尚不存在，
    // canonicalize(NotFound) 失败回落原始路径；文件一经创建，后续线程拿到的是
    // canonical 化路径（Windows 形如 \\?\C:\...）。同一文件两套键 → 两把锁 →
    // 并发 append 交错 write_all 撕裂帧（🔴-18.123 防撕裂被键分裂击穿，
    // plan41-R21 并发测试实证）。改 canonicalize 父目录（写路径的父目录必已
    // 存在，键与文件存在性解耦）后拼接文件名。
    let key: std::path::PathBuf = match journal_path
        .parent()
        .and_then(|p| p.canonicalize().ok())
        .zip(journal_path.file_name())
    {
        Some((parent, name)) => parent.join(name),
        None => journal_path.to_path_buf(),
    };
    let mut guard = JOURNAL_WRITE_LOCKS
        .lock()
        .unwrap_or_else(|p| p.into_inner());
    let map = guard.get_or_insert_with(HashMap::new);
    map.entry(key)
        .or_insert_with(|| std::sync::Arc::new(Mutex::new(())))
        .clone()
}

/// Saga 执行日志条目（用于崩溃恢复）
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SagaJournalEntry {
    pub saga_id: String,
    pub step_name: String,
    pub step_index: usize,
    pub success: bool,
    pub timestamp: u64,
}

/// Saga 执行器
pub struct SagaExecutor;

impl SagaExecutor {
    /// 创建 SagaResult（全部成功）
    pub fn success(step_results: Vec<SagaStepResult>) -> super::types::SagaResult {
        let total = step_results.len();
        let completed = step_results.iter().filter(|r| r.success).count();
        super::types::SagaResult {
            total_steps: total,
            completed_steps: completed,
            failed_step: None,
            error: None,
            compensated: false,
            step_results,
        }
    }

    /// 创建 SagaResult（失败 + 补偿）
    pub fn failure_with_compensation(
        step_results: Vec<SagaStepResult>,
        failed_name: String,
        error: String,
        compensation_results: Vec<SagaStepResult>,
    ) -> super::types::SagaResult {
        let completed = step_results.iter().filter(|r| r.success).count();
        let compensated = !compensation_results.is_empty();
        let mut all_results = step_results;
        all_results.extend(compensation_results);

        super::types::SagaResult {
            total_steps: all_results.len(),
            completed_steps: completed,
            failed_step: Some(failed_name),
            error: Some(error),
            compensated,
            step_results: all_results,
        }
    }

    /// 追加一条日志条目到 WAL 日志文件（postcard 二进制格式，铁律 1 DSQP 协议）
    ///
    /// 格式：[4 字节 LE u32 长度前缀][postcard 序列化数据]
    /// P3.1：写入后 sync_all() 保证落盘（WAL 持久化核心保证）
    ///
    /// 🔴-18.123：每次写操作 open/append/sync/close，不使用全局句柄缓存
    /// （避免缓存陈旧句柄指向已删除 inode 导致写入静默丢失）。
    /// 进程内 per-path 互斥保证并发 append 的帧原子性（见文件头注释）。
    pub fn write_journal_entry(journal_path: &Path, entry: &SagaJournalEntry) -> PksResult<()> {
        let lock = journal_write_lock(journal_path);
        let _guard = lock.lock().unwrap_or_else(|p| p.into_inner());

        // 铁律 1：操作层用二进制序列化（禁止 JSON 文本）
        let encoded = pks_common::binary_codec::pks_codec::serialize(entry)?;
        let len = encoded.len() as u32;

        let mut file = OpenOptions::new()
            .create(true)
            .append(true)
            .open(journal_path)?;

        file.write_all(&len.to_le_bytes())?;
        file.write_all(&encoded)?;
        // P3.1: fsync 落盘，保证进程崩溃时 WAL 数据不丢失
        file.sync_all()
            .map_err(PksError::from)
    }

    /// 标记 saga 完成（写入完成标记条目）
    pub fn mark_saga_complete(journal_path: &Path, saga_id: &str) -> PksResult<()> {
        let entry = SagaJournalEntry {
            saga_id: saga_id.to_string(),
            step_name: "__completed__".into(),
            step_index: usize::MAX,
            success: true,
            timestamp: now_millis(),
        };
        Self::write_journal_entry(journal_path, &entry)
    }

    /// 读取日志，返回未完成 saga 的所有步骤条目（postcard 二进制格式解析）
    pub fn recover_incomplete(journal_path: &Path) -> PksResult<Vec<SagaJournalEntry>> {
        // B107: 改用 BufReader 流式读取，避免大日志文件全量加载导致 OOM
        let file = match std::fs::File::open(journal_path) {
            Ok(f) => f,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(e) => return Err(PksError::Io(e)),
        };
        let mut reader = std::io::BufReader::new(file);

        let mut entries: Vec<SagaJournalEntry> = Vec::new();
        let mut completed_ids: std::collections::HashSet<String> = std::collections::HashSet::new();

        // 按长度前缀逐条流式解析 postcard 记录
        loop {
            // 读取 4 字节长度前缀。read_exact 无法区分"文件干净结束"（0 字节
            // 可读，正常收尾）与"撕裂前缀"（读到 1~3 字节就 EOF）——先探测
            // 实际可读字节数：0 = 干净 EOF；1~3 = 撕裂，按损坏报错。
            use std::io::Read;
            let mut len_buf = [0u8; 4];
            let mut probed = 0usize;
            let prefix_read = loop {
                match reader.read(&mut len_buf[probed..probed + 1]) {
                    Ok(0) => break Err(probed), // EOF：probed = 已读到的字节数
                    Ok(_) => {
                        probed += 1;
                        if probed == 4 {
                            break Ok(());
                        }
                    }
                    Err(e) => return Err(PksError::Io(e)),
                }
            };
            match prefix_read {
                Ok(()) => {}
                Err(0) => break, // 干净 EOF：所有记录完整读完
                Err(n) => {
                    return Err(PksError::StorageError(format!(
                        "journal has torn length prefix ({n} of 4 bytes) after {} entries; \
                         recovery requires manual inspection: {}",
                        entries.len(),
                        journal_path.display()
                    )));
                }
            }
            let len = u32::from_le_bytes(len_buf) as usize;

            // B107: 单条记录大小上限（256MB），防止损坏的 len 字段导致巨型分配
            const MAX_ENTRY_SIZE: usize = 256 * 1024 * 1024;
            if len > MAX_ENTRY_SIZE {
                return Err(PksError::StorageError(format!(
                    "journal record length {len} exceeds limit {MAX_ENTRY_SIZE}; file may be corrupted",
                )));
            }

            // 读取记录体：长度前缀后数据不完整 = 撕裂帧（崩溃/并发写坏）。
            // 恢复期必须报错而非静默截断——部分恢复会让 pending saga 判定失真。
            let mut data = vec![0u8; len];
            match reader.read_exact(&mut data) {
                Ok(()) => {}
                Err(e) if e.kind() == std::io::ErrorKind::UnexpectedEof => {
                    return Err(PksError::StorageError(format!(
                        "journal truncated mid-record (torn tail) at offset after {} entries; \
                         recovery requires manual inspection: {}",
                        entries.len(),
                        journal_path.display()
                    )));
                }
                Err(e) => return Err(PksError::Io(e)),
            }

            let entry: SagaJournalEntry = pks_common::binary_codec::pks_codec::deserialize(&data)?;

            if entry.step_name == "__completed__" {
                completed_ids.insert(entry.saga_id.clone());
            }
            entries.push(entry);
        }

        Ok(entries
            .into_iter()
            .filter(|e| !completed_ids.contains(&e.saga_id))
            .collect())
    }
}

/// 获取当前时间戳（毫秒）
fn now_millis() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}
