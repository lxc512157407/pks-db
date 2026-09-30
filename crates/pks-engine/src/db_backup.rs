use super::*;
impl PksDb {
    /// 备份数据库（KV 刷盘 + 向量索引快照导出）
    pub fn backup(&self, path: &str) -> PksResult<crate::protocol::DsqpResponse> {
        // ── 故障注入点（plan41 #7 按新模块扩 failpoint）──
        // backup 持久化失败注入：验证调用方得 Err + 半截备份不留档
        //（restore 侧拒收不完整快照，见 restore_drill_tests 篡改拒收面）。
        #[cfg(feature = "failpoints")]
        fail::fail_point!("engine_backup", |_| {
            Err(crate::error::PksError::StorageError(
                "injected: engine backup failure".into(),
            ))
        });
        let request = crate::protocol::DsqpRequest {
            operation: crate::protocol::DsqpOperation::Backup,
            backup_path: Some(path.to_string()),
            ..Default::default()
        };
        // 工作项3：复用主执行器——backup/restore 此前新建空执行器，
        // 导致导出的向量索引/GSI 为空（ENGINE-001 数据正确性问题）。复用修正之。
        self.executor.execute(&request)
    }

    /// 从备份恢复数据库（向量索引重建）
    pub fn restore(&self, path: &str) -> PksResult<crate::protocol::DsqpResponse> {
        // ── 故障注入点（plan41 #7）──
        // restore 失败注入：验证失败后库仍可服务（不半死状态）
        #[cfg(feature = "failpoints")]
        fail::fail_point!("engine_restore", |_| {
            Err(crate::error::PksError::StorageError(
                "injected: engine restore failure".into(),
            ))
        });
        let request = crate::protocol::DsqpRequest {
            operation: crate::protocol::DsqpOperation::Restore,
            backup_path: Some(path.to_string()),
            ..Default::default()
        };
        // 工作项3：复用主执行器——backup/restore 此前新建空执行器，
        // 导致导出的向量索引/GSI 为空（ENGINE-001 数据正确性问题）。复用修正之。
        self.executor.execute(&request)
    }

    /// D8：集群级备份——对每个 shard 的 Leader 调 create_snapshot，
    /// 收集所有 shard 快照到目录（serde_json 序列化 `shard_{id}.snap`）。
    ///
    /// 仅在分布式模式（启用 distributed feature 且已注入 runtime）下有效；
    /// 单机模式返回错误提示。
    #[cfg(feature = "distributed")]
    pub fn cluster_backup(&self, path: &str) -> PksResult<()> {
        let runtime = self.distributed.as_ref().ok_or_else(|| {
            crate::error::PksError::Internal(
                pks_common::i18n::msg(
                    "cluster_backup requires the distributed feature and an initialized distributed runtime",
                    &[],
                ),
            )
        })?;
        runtime.cluster_backup(std::path::Path::new(path))
    }

    /// D8：集群级恢复——从目录读各 shard 的快照并调 restore_snapshot。
    #[cfg(feature = "distributed")]
    pub fn cluster_restore(&self, path: &str) -> PksResult<()> {
        let runtime = self.distributed.as_ref().ok_or_else(|| {
            crate::error::PksError::Internal(
                pks_common::i18n::msg(
                    "cluster_restore requires the distributed feature and an initialized distributed runtime",
                    &[],
                ),
            )
        })?;
        runtime.cluster_restore(std::path::Path::new(path))
    }
}
