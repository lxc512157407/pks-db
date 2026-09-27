//! ddl 域方法体（自 trait_impl.rs 抽壳下沉，方法体 1:1）。

use super::*;

impl RemoteShardBackend {

    pub(crate) fn as_any__shell(&self) -> &dyn std::any::Any {
        self
    }

    pub(crate) fn open__shell(&self, path: &std::path::Path) -> PksResult<()> {
        // open 是本地操作，透传到本地 backend
        self.local.open(path)
    }

    pub(crate) fn create_table__shell(&self, entity: &EntityDef) -> PksResult<()> {
        // 🔴-17.3 修复：DDL 先走 Raft 共识，共识成功后才由 state_machine.apply
        // 在 Leader 本地建表——不再先 self.local.create_table 再复制。
        // 原顺序（本地先建表 → 再 Raft 复制）的问题是：复制失败 → Leader 有表、
        // Follower 无表 → 集群 schema 永久分叉。修正后：复制是前提，apply 在
        // Leader 和 Follower 上对等执行（Leader 在 replicate_batch→apply，Follower
        // 在 handle_append_entries→apply），天然一致。
        let entity_json = serde_json::to_vec(entity)
            .map_err(|e| PksError::Internal(format!("EntityDef serialization failed: {e}")))?;
        let entry = crate::storage::wal::WalEntry::new(
            WalLsn(0),
            TxnId(
                // lsn 由 ReplicationCoordinator 分配
                0,
            ),
            WalLsn(0),
            crate::storage::wal::WalOpType::CreateTable,
            entity.table_name.clone(),
            0,
            entity_json,
        );
        // 【统一钩子体系】③ DDL 闸门（P0 修复）：建表原先不过任何权限检查——
        // 普通用户可建任意表。现经 before_gate 走表级授权（CreateTable 映射
        // DsqpOperation::ColumnarCreate，见 hooks::adapters::map_wal_op_to_dsqp）。
        // principal 从 task-local 取（HookCtx::request）；嵌入式无 auth 自然放行。
        if let Some(reg) = &self.hook_registry {
            let hctx = crate::hooks::HookCtx::request(
                crate::storage::wal::WalOpType::CreateTable,
                &entity.table_name,
                0,
            );
            if let Some(r) = reg.run_before_gate(&hctx) {
                return r;
            }
        }
        self.hook
            .on_batch_flushed(&[entry], crate::distributed::types::AckLevel::Majority)?;
        // CR-2026-09-08-P16：Raft 共识成功后，**发起端本地立即建 namespace**。
        // 真 leader（Multi-Raft 下按 shard 路由，可能是别的节点）apply 的是它
        // 自己的 storage/graph；发起端若不本地建，共识已成功但本节点
        // executor 仍 table not found（时序缺陷：apply 只发生在 leader）。
        // 幂等容错：本地已建（例如本机就是 leader 已 apply）返回 ValidationError，
        // 吞掉；其他错误（IO）传播。graph 注册由 P15 的 apply 端 + 本节点
        // executor.create_table 上游完成（PksDb::create_table 注册后调本方法）。
        if let Err(e) = self.local.create_table(entity) {
            match e {
                PksError::ValidationError(_) => {} // 已存在（leader 已 apply 到本机）
                other => return Err(other),
            }
        }
        Ok(())
    }

    pub(crate) fn drop_table__shell(&self, table: &str) -> PksResult<()> {
        // 🔴-17.3 修复：同 create_table——先 Raft 共识，apply 阶段才本地删表。
        let entry = crate::storage::wal::WalEntry::new(
            WalLsn(0),
            TxnId(0),
            WalLsn(0),
            crate::storage::wal::WalOpType::DropTable,
            table.to_string(),
            0,
            vec![],
        );
        // 【统一钩子体系】③ DDL 闸门（P0 修复）：删表原先只挡不可变系统表
        // （state_machine apply 侧），Leader 入口无权限检查——普通用户可删
        // 任意业务表。现经 before_gate 走表级授权（DropTable → DsqpOperation::DropTable）。
        if let Some(reg) = &self.hook_registry {
            let hctx =
                crate::hooks::HookCtx::request(crate::storage::wal::WalOpType::DropTable, table, 0);
            if let Some(r) = reg.run_before_gate(&hctx) {
                return r;
            }
        }
        self.hook
            .on_batch_flushed(&[entry], crate::distributed::types::AckLevel::Majority)?;
                Ok(())
    }
}
