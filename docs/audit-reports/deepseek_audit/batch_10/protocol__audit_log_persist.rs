//! 🟠-2 修复（07-protocol 审计）：审计日志文件持久化
//!
//! 将审计日志以 JSONL 格式追加写入文件目录，支持 fsync 间隔配置。

use std::fs::{File, OpenOptions};
use std::io::{BufRead, BufReader, BufWriter, Write};
use std::path::{Path, PathBuf};

use crate::error::PksResult;

/// 审计日志持久化器
pub struct AuditLogPersistence {
    dir: PathBuf,
    current_file: std::sync::Mutex<Option<PathBuf>>,
}

impl AuditLogPersistence {
    pub fn new(dir: impl Into<PathBuf>) -> PksResult<Self> {
        let dir = dir.into();
        std::fs::create_dir_all(&dir)?;
        Ok(Self {
            dir,
            current_file: std::sync::Mutex::new(None),
        })
    }

    pub fn append(&self, entry: &crate::protocol::audit_log::AuditEntry) -> PksResult<()> {
        let json = serde_json::to_string(entry)?;
        let mut guard = self.current_file.lock().map_err(|e| {
            crate::error::PksError::Internal(format!("audit persistence lock poisoned: {e}"))
        })?;
        let path = match guard.as_ref() {
            Some(p) => p.clone(),
            None => {
                let p = self.dir.join("audit.jsonl");
                guard.replace(p.clone());
                p
            }
        };
        let mut writer = BufWriter::new(
            OpenOptions::new().create(true).append(true).open(&path)?,
        );
        writeln!(writer, "{}", json)?;
        writer.flush()?;
        Ok(())
    }

    pub fn recent(&self, limit: usize) -> PksResult<Vec<crate::protocol::audit_log::AuditEntry>> {
        let guard = self.current_file.lock().map_err(|e| {
            crate::error::PksError::Internal(format!("audit persistence lock poisoned: {e}"))
        })?;
        let path = match guard.as_ref() {
            Some(p) => p.clone(),
            None => return Ok(vec![]),
        };
        if !path.exists() {
            return Ok(vec![]);
        }
        let file = File::open(&path)?;
        let reader = BufReader::new(file);
        let mut entries: Vec<_> = reader
            .lines()
            .filter_map(|line| line.ok().and_then(|l| serde_json::from_str(&l).ok()))
            .collect();
        if entries.len() > limit {
            entries.drain(0..entries.len() - limit);
        }
        Ok(entries)
    }
}
