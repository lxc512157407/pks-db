//! sequence — SQL SEQUENCE 生成器（可编程性 #9 分期第一子项，2026-09-30）。
//!
//! 支持 `CREATE SEQUENCE` / `DROP SEQUENCE` 与 `nextval()` / `currval()`。
//! 序列定义持久化到 persist 根目录的 `sequences.json`——与 `views.json` 同位置同理：
//! 不落 `schemas/`，否则会被 PaxBackend 的 schema 扫描当作 EntityDef 解析而失败。
//!
//! 说明：本项为 #9 分期中「最简单、先做」的子项（见 docs/sql-compat-full-plan.md §#9）。
//! 触发器 / 存储过程 / UDF / 定时事件仍未提供，router 层对它们显式报错而非静默忽略。

use crate::error::{PksError, PksResult};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;

/// 序列定义（持久化单元）。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SequenceDef {
    /// 起始值（`START WITH`）
    pub start: i64,
    /// 步长（`INCREMENT BY`，可为负；0 非法）
    pub increment: i64,
    /// 最近一次 nextval 产出的值；None 表示尚未取过
    pub last: Option<i64>,
}

#[derive(Debug, Serialize, Deserialize)]
struct SequenceSnapshot {
    sequences: HashMap<String, SequenceDef>,
}

impl super::PksDb {
    /// `CREATE SEQUENCE`：重名报错（IF NOT EXISTS 由调用方先判）。
    pub fn create_sequence(&self, name: &str, start: i64, increment: i64) -> PksResult<()> {
        if increment == 0 {
            return Err(PksError::ValidationError(
                "CREATE SEQUENCE: INCREMENT must not be 0".into(),
            ));
        }
        let _guard = self.schema_lock.lock();
        if self.sequences.contains_key(name) {
            return Err(PksError::ValidationError(format!(
                "sequence '{name}' already exists"
            )));
        }
        self.sequences.insert(
            name.to_string(),
            SequenceDef {
                start,
                increment,
                last: None,
            },
        );
        self.save_sequences_locked()
    }

    /// `DROP SEQUENCE`：不存在报错（IF EXISTS 由调用方先判）。
    pub fn drop_sequence(&self, name: &str) -> PksResult<()> {
        let _guard = self.schema_lock.lock();
        if self.sequences.remove(name).is_none() {
            return Err(PksError::ValidationError(format!(
                "sequence '{name}' does not exist"
            )));
        }
        self.save_sequences_locked()
    }

    /// `nextval('s')`：推进并返回下一个值。首次返回 start，之后每次 += increment。
    pub fn sequence_nextval(&self, name: &str) -> PksResult<i64> {
        let _guard = self.schema_lock.lock();
        let next = {
            let mut seq = self.sequences.get_mut(name).ok_or_else(|| {
                PksError::ValidationError(format!("sequence '{name}' does not exist"))
            })?;
            let next = match seq.last {
                Some(l) => l + seq.increment,
                None => seq.start,
            };
            seq.last = Some(next);
            next
        };
        self.save_sequences_locked()?;
        Ok(next)
    }

    /// `currval('s')`：返回最近一次 nextval 产出的值；未取过则报错。
    pub fn sequence_currval(&self, name: &str) -> PksResult<i64> {
        let seq = self.sequences.get(name).ok_or_else(|| {
            PksError::ValidationError(format!("sequence '{name}' does not exist"))
        })?;
        seq.last.ok_or_else(|| {
            PksError::ValidationError(format!(
                "sequence '{name}' has not been evaluated yet; call nextval() first"
            ))
        })
    }

    /// 落盘。**调用方须已持有 `schema_lock`**（本方法不重复加锁，避免不可重入死锁）。
    fn save_sequences_locked(&self) -> PksResult<()> {
        let dir = match self.persist_dir.as_ref() {
            Some(d) => d.clone(),
            None => return Ok(()),
        };
        let map: HashMap<String, SequenceDef> = self
            .sequences
            .iter()
            .map(|e| (e.key().clone(), e.value().clone()))
            .collect();
        let snapshot = SequenceSnapshot { sequences: map };
        let json = serde_json::to_string_pretty(&snapshot)
            .map_err(|e| PksError::IoError(format!("serialize sequences failed: {e}")))?;
        std::fs::write(dir.join("sequences.json"), json)
            .map_err(|e| PksError::IoError(format!("write sequences.json failed: {e}")))
    }

    /// 开库时恢复（db_construct 调用）。失败仅告警，不阻断开库。
    pub(crate) fn load_sequences(&self) {
        let dir = match self.persist_dir.as_ref() {
            Some(d) => d.clone(),
            None => return,
        };
        let path = dir.join("sequences.json");
        if !path.exists() {
            return;
        }
        let json = match std::fs::read_to_string(&path) {
            Ok(j) => j,
            Err(e) => {
                tracing::warn!(error = %e, "sequences.json read failed, sequence restore skipped");
                return;
            }
        };
        match serde_json::from_str::<SequenceSnapshot>(&json) {
            Ok(s) => {
                for (k, v) in s.sequences {
                    self.sequences.insert(k, v);
                }
            }
            Err(e) => tracing::warn!(error = %e, "sequences.json parse failed, sequence restore skipped"),
        }
    }
}
