use super::DistributedRuntime;
use crate::error::PksResult;

// ─── D8：备份 manifest（2026-08-08） ─────────────────────────────────────────

/// manifest.json 中单个 shard 的元数据。
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct BackupShardEntry {
    pub shard_id: u32,
    pub last_included_index: u64,
    pub last_included_term: u64,
    pub bytes: u64,
    /// 快照产生的 Unix 时间戳（秒）。
    pub timestamp: u64,
}

/// manifest.json 根结构：记录本次备份的全部 shard 元数据。
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct BackupManifest {
    pub backup_time: u64,
    pub shard_count: u32,
    pub shards: Vec<BackupShardEntry>,
}

/// D8 cluster_restore：校验 manifest 声明的所有 shard 文件存在，缺则报错；
/// 并做时间戳漂移检查（各 shard 快照时间差 > 60s 则 warn）。
fn validate_manifest_shards(mf: &BackupManifest, path: &std::path::Path) -> PksResult<()> {
    for entry in &mf.shards {
        let file = path.join(format!("shard_{}.snap", entry.shard_id));
        if !file.exists() {
            return Err(crate::error::PksError::Internal(pks_common::i18n::msg(
                "D8 cluster_restore: manifest declares shard {0} but the file is missing: {1}",
                &[&entry.shard_id.to_string(), &file.display().to_string()],
            )));
        }
    }
    // 时间戳漂移检查：各 shard 快照时间差 > 60s 则 warn（非同一时刻快照）。
    if mf.shards.len() > 1 {
        let times: Vec<u64> = mf.shards.iter().map(|s| s.timestamp).collect();
        let (min, max) = times
            .iter()
            .fold((u64::MAX, 0u64), |(mn, mx), &t| (mn.min(t), mx.max(t)));
        if max.saturating_sub(min) > 60 {
            tracing::warn!(
                drift_secs = max - min,
                "cluster_restore: shard snapshot timestamps drift over 60s; restore point may not be fully consistent"
            );
        }
    }
    Ok(())
}

impl DistributedRuntime {
    // ─── D8：分布式集群备份/恢复（2026-08-08 接线） ───────────────────────────

    /// D8：集群级备份——对每个 shard 的 Leader 调 `create_snapshot`，
    /// 将各 shard 的 Snapshot 序列化（serde_json）写到 `path/shard_{id}.snap`。
    ///
    /// 简化版：仅备份本节点已知的所有 shard coordinator（Leader 视图）。
    /// 单 group 模式（无 per-shard coordinator）仅写 `shard_0.snap`。
    pub fn cluster_backup(&self, path: &std::path::Path) -> PksResult<()> {
        std::fs::create_dir_all(path)?;
        let shards = self.shard_coordinators.read().clone();

        // D8 manifest：记录各 shard 快照元数据，供 restore 时校验完整性。
        let mut manifest = BackupManifest {
            backup_time: std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_secs())
                .unwrap_or(0),
            shard_count: 0,
            shards: Vec::new(),
        };

        if shards.is_empty() {
            // 单 group：用默认 coordinator（shard 0）
            let snap = self.coordinator.create_snapshot()?;
            let file = path.join("shard_0.snap");
            let json = serde_json::to_vec(&snap)?;
            std::fs::write(&file, &json)?;
            manifest.shard_count = 1;
            manifest.shards.push(BackupShardEntry {
                shard_id: 0,
                last_included_index: snap.last_included_index,
                last_included_term: snap.last_included_term,
                bytes: snap.data.len() as u64,
                timestamp: manifest.backup_time,
            });
            let mf = path.join("manifest.json");
            std::fs::write(&mf, serde_json::to_vec_pretty(&manifest)?)?;
            tracing::info!(
                file = %file.display(),
                index = snap.last_included_index,
                bytes = snap.data.len(),
                "cluster_backup: shard_0 snapshot written"
            );
            return Ok(());
        }

        for (sid, coord) in &shards {
            let snap = coord.create_snapshot()?;
            let file = path.join(format!("shard_{}.snap", sid.0));
            let json = serde_json::to_vec(&snap)?;
            std::fs::write(&file, &json)?;
            manifest.shards.push(BackupShardEntry {
                shard_id: sid.0,
                last_included_index: snap.last_included_index,
                last_included_term: snap.last_included_term,
                bytes: snap.data.len() as u64,
                timestamp: manifest.backup_time,
            });
            tracing::info!(
                shard = sid.0,
                file = %file.display(),
                index = snap.last_included_index,
                bytes = snap.data.len(),
                "cluster_backup: shard snapshot written"
            );
        }
        manifest.shard_count = manifest.shards.len() as u32;
        let mf = path.join("manifest.json");
        std::fs::write(&mf, serde_json::to_vec_pretty(&manifest)?)?;
        tracing::info!(
            manifest = %mf.display(),
            shard_count = manifest.shard_count,
            "cluster_backup: manifest.json written"
        );
        Ok(())
    }

    /// D8：集群级恢复——从 `path/shard_{id}.snap` 读各 shard 的 Snapshot，
    /// 调 `state_machine.restore_snapshot` 重建状态机。
    ///
    /// 简化版：逐 shard 反序列化 + restore_snapshot。仅恢复本地已注册的 shard。
    pub fn cluster_restore(&self, path: &std::path::Path) -> PksResult<()> {
        let shards = self.shard_coordinators.read().clone();

        // D8：先读 manifest.json 校验完整性，缺文件报错而非静默跳过。
        let manifest_path = path.join("manifest.json");
        let manifest: Option<BackupManifest> = if manifest_path.exists() {
            match serde_json::from_slice(&std::fs::read(&manifest_path)?) {
                Ok(m) => Some(m),
                Err(e) => {
                    tracing::warn!(error = %e, "cluster_restore: manifest.json parse failed; falling back to per-file restore");
                    None
                }
            }
        } else {
            tracing::warn!("cluster_restore: manifest.json missing; falling back to per-file restore");
            None
        };

        if shards.is_empty() {
            // 单 group：恢复 shard_0
            let file = path.join("shard_0.snap");
            let json = std::fs::read(&file).map_err(|e| {
                crate::error::PksError::Internal(pks_common::i18n::msg(
                    "D8 cluster_restore: shard_0 snapshot file missing: {0}",
                    &[&e.to_string()],
                ))
            })?;
            let snap: crate::distributed::state_machine::Snapshot = serde_json::from_slice(&json)?;
            self.coordinator.state_machine().restore_snapshot(&snap)?;
            tracing::info!(
                file = %file.display(),
                index = snap.last_included_index,
                "cluster_restore: shard_0 restored"
            );
            return Ok(());
        }

        // 有 manifest：校验所有 shard 文件存在，缺则报错。
        if let Some(ref mf) = manifest {
            validate_manifest_shards(mf, path)?;
        }

        for (sid, coord) in &shards {
            let file = path.join(format!("shard_{}.snap", sid.0));
            if !file.exists() {
                // 有 manifest 的已在上一步校验；无 manifest 的此处也报错而非跳过。
                return Err(crate::error::PksError::Internal(pks_common::i18n::msg(
                    "D8 cluster_restore: shard {0} snapshot file missing: {1}",
                    &[&sid.0.to_string(), &file.display().to_string()],
                )));
            }
            let json = std::fs::read(&file)?;
            let snap: crate::distributed::state_machine::Snapshot = serde_json::from_slice(&json)?;
            coord.state_machine().restore_snapshot(&snap)?;
            tracing::info!(
                shard = sid.0,
                file = %file.display(),
                index = snap.last_included_index,
                "cluster_restore: shard restored"
            );
        }
        Ok(())
    }
}
