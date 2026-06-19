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

    /// 追加一条日志条目到 WAL 日志文件
    pub fn write_journal_entry(
        journal_path: &Path,
        entry: &SagaJournalEntry,
    ) -> Result<(), String> {
        let mut file = OpenOptions::new()
            .create(true)
            .append(true)
            .open(journal_path)
            .map_err(|e| format!("打开日志文件失败: {}", e))?;
        let line =
            serde_json::to_string(entry).map_err(|e| format!("序列化日志条目失败: {}", e))?;
        writeln!(file, "{}", line).map_err(|e| format!("写入日志文件失败: {}", e))
    }

    /// 标记 saga 完成（写入完成标记行）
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

    /// 读取日志，返回未完成 saga 的所有步骤条目
    pub fn recover_incomplete(journal_path: &Path) -> Result<Vec<SagaJournalEntry>, String> {
        let content = std::fs::read_to_string(journal_path)
            .map_err(|e| format!("读取日志文件失败: {}", e))?;

        let mut entries: Vec<SagaJournalEntry> = Vec::new();
        let mut completed_ids: std::collections::HashSet<String> = std::collections::HashSet::new();

        for line in content.lines() {
            if line.trim().is_empty() {
                continue;
            }
            let entry: SagaJournalEntry =
                serde_json::from_str(line).map_err(|e| format!("解析日志行失败: {}", e))?;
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
