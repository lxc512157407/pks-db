//! plan64：文件级快照 AS OF 的 engine 面（PksDb API + 周期调度装配）。
//!
//! - `snapshot_table` / `snapshot_all`：显式采集（SNAPSHOT TABLE 语句的落点）；
//! - `scan_table_as_of`：AS OF 读（FOR SYSTEM_TIME AS OF commit_ts 语义的
//!   文件快照通道，与既有 WAL 回放的 pitr_scan_as_of 并列——LSN 轴走 WAL、
//!   commit_ts 轴走代际文件，两轴共存）；
//! - `start_auto_snapshot_if_enabled`：`[snapshot]` 段装配（builder_build 调），
//!   照 backup 调度器样板（Weak upgrade + sleep 循环）。

use super::*;
use pks_common::error::PksError;
use pks_common::value::Row;

impl PksDb {
    /// 显式快照一张表（SNAPSHOT TABLE t [AS name] 的落点）。
    /// 返回本代 commit 水位（AS OF 的时点凭据）。
    pub async fn snapshot_table(&self, table: &str, name: Option<&str>) -> PksResult<u64> {
        let storage: Arc<dyn crate::storage::pks_backend::StorageBackend> =
            self.storage_handle().clone();
        let table_owned = table.to_string();
        let name_owned = name.map(|s| s.to_string());
        let run = move || {
            let pax = storage
                .as_any()
                .downcast_ref::<crate::storage::pax_backend::PaxBackend>()
                .ok_or_else(|| {
                    PksError::InvalidOperation(
                        "SNAPSHOT TABLE requires a PaxBackend storage".into(),
                    )
                })?;
            pax.snapshot_table(&table_owned, name_owned.as_deref())
        };
        tokio::task::spawn_blocking(run)
            .await
            .map_err(|e| PksError::Internal(format!("snapshot join error: {e}")))?
    }

    /// 全库快照（调度器与关库路径共用）。
    pub async fn snapshot_all(&self) -> PksResult<Vec<(String, u64)>> {
        let storage: Arc<dyn crate::storage::pks_backend::StorageBackend> =
            self.storage_handle().clone();
        let run = move || {
            let pax = storage
                .as_any()
                .downcast_ref::<crate::storage::pax_backend::PaxBackend>()
                .ok_or_else(|| {
                    PksError::InvalidOperation("snapshot requires a PaxBackend storage".into())
                })?;
            pax.snapshot_all_tables()
        };
        tokio::task::spawn_blocking(run)
            .await
            .map_err(|e| PksError::Internal(format!("snapshot join error: {e}")))?
    }

    /// AS OF（commit_ts 轴）读一张表的全行视图（时间旅行）。
    pub async fn scan_table_as_of(&self, table: &str, ts: u64) -> PksResult<Vec<Row>> {
        let storage: Arc<dyn crate::storage::pks_backend::StorageBackend> =
            self.storage_handle().clone();
        let table_owned = table.to_string();
        let run = move || {
            let pax = storage
                .as_any()
                .downcast_ref::<crate::storage::pax_backend::PaxBackend>()
                .ok_or_else(|| {
                    PksError::InvalidOperation("AS OF requires a PaxBackend storage".into())
                })?;
            pax.scan_table_as_of(&table_owned, ts)
        };
        tokio::task::spawn_blocking(run)
            .await
            .map_err(|e| PksError::Internal(format!("as-of join error: {e}")))?
    }

    /// 快照代清单（SHOW SNAPSHOTS 的数据面）。
    pub async fn snapshot_generations(
        &self,
        table: &str,
    ) -> PksResult<
        Vec<crate::storage::pax_backend::utils::snapshot_manifest::SnapshotEntry>,
    > {
        let storage: Arc<dyn crate::storage::pks_backend::StorageBackend> =
            self.storage_handle().clone();
        let table_owned = table.to_string();
        let run = move || {
            let pax = storage
                .as_any()
                .downcast_ref::<crate::storage::pax_backend::PaxBackend>()
                .ok_or_else(|| {
                    PksError::InvalidOperation("SNAPSHOT list requires a PaxBackend storage".into())
                })?;
            pax.snapshot_generations(&table_owned)
        };
        tokio::task::spawn_blocking(run)
            .await
            .map_err(|e| PksError::Internal(format!("snapshot list join error: {e}")))?
    }
}
