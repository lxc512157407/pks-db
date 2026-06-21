//! Saga 执行器（编排器）
//!
//! 职责：
//!   1. 按顺序执行 steps 中的每个 DSQP 操作
//!   2. 记录每步的执行结果
//!   3. 某步失败时，逆序查找 compensations 并执行
//!   4. 返回完整的执行报告

use super::types::SagaStepResult;
use serde::{Deserialize, Serialize};
use std::fs::OpenOptions;
use std::io::Write;
use std::path::Path;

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
        super::types::SagaResult {
            total_steps: total,
            completed_steps: total,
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

    /// 追加一条日志条目到 WAL 日志文件（bincode 二进制格式，铁律 1 DSQP 协议）
    ///
    /// 格式：[4 字节 LE u32 长度前缀][bincode 序列化数据]
    /// P3.1：写入后 sync_all() 保证落盘（WAL 持久化核心保证）
    pub fn write_journal_entry(
        journal_path: &Path,
        entry: &SagaJournalEntry,
    ) -> Result<(), String> {
        let mut file = OpenOptions::new()
            .create(true)
            .append(true)
            .open(journal_path)
            .map_err(|e| format!("打开日志文件失败: {}", e))?;
        // 铁律 1：操作层用二进制序列化（禁止 JSON 文本）
        let encoded =
            bincode::serialize(entry).map_err(|e| format!("序列化日志条目失败: {}", e))?;
        let len = encoded.len() as u32;
        file.write_all(&len.to_le_bytes())
            .map_err(|e| format!("写入日志长度失败: {}", e))?;
        file.write_all(&encoded)
            .map_err(|e| format!("写入日志数据失败: {}", e))?;
        // P3.1: fsync 落盘，保证进程崩溃时 WAL 数据不丢失
        file.sync_all()
            .map_err(|e| format!("fsync 日志文件失败: {}", e))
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

    /// 读取日志，返回未完成 saga 的所有步骤条目（bincode 二进制格式解析）
    pub fn recover_incomplete(journal_path: &Path) -> Result<Vec<SagaJournalEntry>, String> {
        let data = std::fs::read(journal_path).map_err(|e| format!("读取日志文件失败: {}", e))?;

        let mut entries: Vec<SagaJournalEntry> = Vec::new();
        let mut completed_ids: std::collections::HashSet<String> = std::collections::HashSet::new();
        let mut offset = 0;

        // 按长度前缀逐条解析 bincode 记录
        while offset + 4 <= data.len() {
            let len = u32::from_le_bytes([
                data[offset],
                data[offset + 1],
                data[offset + 2],
                data[offset + 3],
            ]) as usize;
            offset += 4;

            if offset + len > data.len() {
                return Err("日志文件损坏：记录长度超出文件边界".into());
            }

            let entry: SagaJournalEntry = bincode::deserialize(&data[offset..offset + len])
                .map_err(|e| format!("反序列化日志条目失败: {}", e))?;
            offset += len;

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

#[cfg(test)]
mod tests {
    use super::*;

    /// P3.1: WAL 写入 + 恢复往返测试
    #[test]
    fn test_wal_write_and_recover() {
        let dir = std::env::temp_dir();
        let path = dir.join(format!("pks_saga_wal_test_{}.log", std::process::id()));
        let _ = std::fs::remove_file(&path);

        // 写入 3 条步骤日志
        let entry1 = SagaJournalEntry {
            saga_id: "saga-1".into(),
            step_name: "step1".into(),
            step_index: 0,
            success: true,
            timestamp: 1000,
        };
        let entry2 = SagaJournalEntry {
            saga_id: "saga-1".into(),
            step_name: "step2".into(),
            step_index: 1,
            success: true,
            timestamp: 2000,
        };
        SagaExecutor::write_journal_entry(&path, &entry1).unwrap();
        SagaExecutor::write_journal_entry(&path, &entry2).unwrap();

        // 恢复：应得到 2 条未完成条目
        let recovered = SagaExecutor::recover_incomplete(&path).unwrap();
        assert_eq!(recovered.len(), 2);
        assert_eq!(recovered[0].step_name, "step1");
        assert_eq!(recovered[1].step_name, "step2");

        let _ = std::fs::remove_file(&path);
    }

    /// P3.1: mark_saga_complete 后，recover 应过滤掉已完成 saga
    #[test]
    fn test_wal_complete_filters_recovered() {
        let dir = std::env::temp_dir();
        let path = dir.join(format!("pks_saga_wal_complete_{}.log", std::process::id()));
        let _ = std::fs::remove_file(&path);

        let entry = SagaJournalEntry {
            saga_id: "saga-x".into(),
            step_name: "step1".into(),
            step_index: 0,
            success: true,
            timestamp: 100,
        };
        SagaExecutor::write_journal_entry(&path, &entry).unwrap();
        SagaExecutor::mark_saga_complete(&path, "saga-x").unwrap();

        // 恢复：saga-x 已完成，应返回空
        let recovered = SagaExecutor::recover_incomplete(&path).unwrap();
        assert!(recovered.is_empty(), "已完成 saga 不应出现在恢复列表");

        let _ = std::fs::remove_file(&path);
    }

    /// P3.1: WAL 文件是二进制格式（非 JSON 文本）
    #[test]
    fn test_wal_is_binary_not_json() {
        let dir = std::env::temp_dir();
        let path = dir.join(format!("pks_saga_wal_binary_{}.log", std::process::id()));
        let _ = std::fs::remove_file(&path);

        let entry = SagaJournalEntry {
            saga_id: "saga-b".into(),
            step_name: "step1".into(),
            step_index: 0,
            success: true,
            timestamp: 42,
        };
        SagaExecutor::write_journal_entry(&path, &entry).unwrap();

        let raw = std::fs::read(&path).unwrap();
        // 二进制 WAL：前 4 字节是长度前缀（bincode 记录长度）
        let len = u32::from_le_bytes([raw[0], raw[1], raw[2], raw[3]]);
        assert!(len > 0 && (len as usize + 4) <= raw.len());
        // 不应以 JSON 文本开头（'{' 或 '['）
        assert_ne!(raw[4], b'{', "WAL 不应是 JSON 格式");
        assert_ne!(raw[4], b'[', "WAL 不应是 JSON 格式");

        let _ = std::fs::remove_file(&path);
    }
}
