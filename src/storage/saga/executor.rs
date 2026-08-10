//! Saga 执行器（编排器）
//!
//! 职责：
//!   1. 按顺序执行 steps 中的每个 DSQP 操作
//!   2. 记录每步的执行结果
//!   3. 某步失败时，逆序查找 compensations 并执行
//!   4. 返回完整的执行报告

use super::types::SagaStepResult;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::fs::{File, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

// B44: 全局缓存已打开的 journal 文件句柄，避免每次写日志都 open/close
// 键为规范化路径，值为已打开的 File（以 append 模式）
static JOURNAL_FILE_CACHE: once_cell::sync::Lazy<Mutex<HashMap<PathBuf, File>>> =
    once_cell::sync::Lazy::new(|| Mutex::new(HashMap::new()));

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
    /// B44: 使用全局文件句柄缓存，避免每次写日志都 open/close 造成 fd 压力
    pub fn write_journal_entry(
        journal_path: &Path,
        entry: &SagaJournalEntry,
    ) -> Result<(), String> {
        let canonical = journal_path
            .canonicalize()
            .unwrap_or_else(|_| journal_path.to_path_buf());

        // 铁律 1：操作层用二进制序列化（禁止 JSON 文本）
        let encoded = crate::storage::binary_codec::pks_codec::serialize(entry)
            .map_err(|e| format!("序列化日志条目失败: {e}"))?;
        let len = encoded.len() as u32;

        let mut cache = JOURNAL_FILE_CACHE
            .lock()
            .map_err(|e| format!("journal 缓存锁中毒: {e}"))?;

        // 若路径不在缓存中，打开文件并缓存句柄
        // AUDIT-2026-08-10 处置（🟠，未修）：缓存 key 仅为路径，
        // 文件被外部删除后 handle stale。修复：写失败时重试重新打开。
        let file = cache.entry(canonical).or_insert(
            OpenOptions::new()
                .create(true)
                .append(true)
                .open(journal_path)
                .map_err(|e| format!("打开日志文件失败: {e}"))?,
        );

        file.write_all(&len.to_le_bytes())
            .map_err(|e| format!("写入日志长度失败: {e}"))?;
        file.write_all(&encoded)
            .map_err(|e| format!("写入日志数据失败: {e}"))?;
        // P3.1: fsync 落盘，保证进程崩溃时 WAL 数据不丢失
        file.sync_all()
            .map_err(|e| format!("fsync 日志文件失败: {e}"))
    }

    /// 标记 saga 完成（写入完成标记条目）
    pub fn mark_saga_complete(journal_path: &Path, saga_id: &str) -> Result<(), String> {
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
    pub fn recover_incomplete(journal_path: &Path) -> Result<Vec<SagaJournalEntry>, String> {
        // B107: 改用 BufReader 流式读取，避免大日志文件全量加载导致 OOM
        let file = match std::fs::File::open(journal_path) {
            Ok(f) => f,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(e) => return Err(format!("打开日志文件失败: {e}")),
        };
        let mut reader = std::io::BufReader::new(file);

        let mut entries: Vec<SagaJournalEntry> = Vec::new();
        let mut completed_ids: std::collections::HashSet<String> = std::collections::HashSet::new();

        // 按长度前缀逐条流式解析 postcard 记录
        loop {
            // 读取 4 字节长度前缀
            use std::io::Read;
            let mut len_buf = [0u8; 4];
            match reader.read_exact(&mut len_buf) {
                Ok(()) => {}
                Err(e) if e.kind() == std::io::ErrorKind::UnexpectedEof => break,
                Err(e) => return Err(format!("读取日志长度前缀失败: {e}")),
            }
            let len = u32::from_le_bytes(len_buf) as usize;

            // B107: 单条记录大小上限（256MB），防止损坏的 len 字段导致巨型分配
            const MAX_ENTRY_SIZE: usize = 256 * 1024 * 1024;
            if len > MAX_ENTRY_SIZE {
                return Err(format!(
                    "日志记录长度 {len} 超出上限 {MAX_ENTRY_SIZE}，文件可能已损坏",
                ));
            }

            // 读取记录体
            let mut data = vec![0u8; len];
            reader
                .read_exact(&mut data)
                .map_err(|e| format!("读取日志记录体失败: {e}"))?;

            let entry: SagaJournalEntry =
                crate::storage::binary_codec::pks_codec::deserialize(&data)
                    .map_err(|e| format!("反序列化日志条目失败: {e}"))?;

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
