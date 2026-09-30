use super::SharedWal;
use crate::distributed::types::AckLevel;
use crate::error::PksResult;
use crate::storage::wal::WalEntry;
use std::path::PathBuf;
use std::sync::Arc;

// ────────────────────────────────────────────────────────────────────────────────
// LocalSharedWal — Phase 1/2 兼容适配器
// ────────────────────────────────────────────────────────────────────────────────

/// 本地 WAL 适配器（包装 `GroupCommitWal`）
///
/// Phase 1/2 行为不变：写入走本地 `GroupCommitWal` + `WalReplicationHook`。
/// Phase 3 可以无缝替换为 `PalfWal` 而不影响上层。
///
/// **关键设计**：`append()` 内部同时做两件事：
/// 1. `GroupCommitWal::write_batch_async()` — 本地攒批 fsync
/// 2. `WalReplicationHook::on_batch_flushed()` — Raft 复制（Majority 等 ACK）
///
/// 这保证 Phase 1/2 的"攒批 + Raft 复制"语义完全保留。
pub struct LocalSharedWal {
    /// 底层 GroupCommitWal
    wal: Arc<crate::storage::wal::GroupCommitWal>,
    /// Raft 复制 Hook（单节点模式为 NoopReplicationHook）
    hook: Arc<dyn crate::distributed::wal_hook::WalReplicationHook>,
    /// 默认 AckLevel（单节点模式常量；复制模式由配置驱动）
    #[allow(dead_code)]
    default_ack: AckLevel,
    /// WAL 文件路径（用于 read_from 恢复）
    wal_path: PathBuf,
    /// 统一钩子注册中心（PksHook，新体系）。None = 走旧 hook 路径（兼容）。
    hook_registry: Option<Arc<crate::hooks::HookRegistry>>,
}

impl LocalSharedWal {
    /// 创建共享 WAL 适配器
    pub fn new(
        wal: Arc<crate::storage::wal::GroupCommitWal>,
        hook: Arc<dyn crate::distributed::wal_hook::WalReplicationHook>,
        default_ack: AckLevel,
        wal_path: PathBuf,
    ) -> Self {
        Self {
            wal,
            hook,
            default_ack,
            wal_path,
            hook_registry: None,
        }
    }

    /// 创建单节点模式（无 Raft 复制）
    pub fn single_node(wal: Arc<crate::storage::wal::GroupCommitWal>, wal_path: PathBuf) -> Self {
        Self {
            wal,
            hook: Arc::new(crate::distributed::wal_hook::NoopReplicationHook),
            default_ack: AckLevel::LeaderOnly,
            wal_path,
            hook_registry: None,
        }
    }

    /// 注入统一钩子注册中心（after_wal / on_batch 挂载点）。
    pub fn with_hook_registry(mut self, reg: Arc<crate::hooks::HookRegistry>) -> Self {
        self.hook_registry = Some(reg);
        self
    }

    /// 获取底层 GroupCommitWal（用于需要 fsync 保证的场景）
    pub fn inner(&self) -> &Arc<crate::storage::wal::GroupCommitWal> {
        &self.wal
    }

    /// 对首批条目运行钩子（如 before_batch / after_batch，只观测批次起点）。
    /// 无 registry 或空批次时不执行。
    fn run_hook_on_first<F>(
        registry: &Option<Arc<crate::hooks::HookRegistry>>,
        entries: &[WalEntry],
        f: F,
    ) where
        F: Fn(&crate::hooks::HookRegistry, &crate::hooks::HookCtx),
    {
        let Some(reg) = registry else { return };
        let Some(first) = entries.first() else { return };
        let hctx = crate::hooks::HookCtx::from_entry(first);
        f(reg, &hctx);
    }

    /// 对全部条目逐条运行钩子（如 before_wal / after_wal，每条都观测）。
    /// 无 registry 时不执行。
    fn run_hook_on_all<F>(
        registry: &Option<Arc<crate::hooks::HookRegistry>>,
        entries: &[WalEntry],
        f: F,
    ) where
        F: Fn(&crate::hooks::HookRegistry, &crate::hooks::HookCtx),
    {
        let Some(reg) = registry else { return };
        for e in entries {
            let hctx = crate::hooks::HookCtx::from_entry(e);
            f(reg, &hctx);
        }
    }
}

impl SharedWal for LocalSharedWal {
    /// plan26 3.6：本地形态转型钩子（admin WAL 热调链路）
    fn as_local(&self) -> Option<&LocalSharedWal> {
        Some(self)
    }

    fn append(&self, entries: &[WalEntry], ack_level: AckLevel) -> PksResult<Vec<u64>> {
        if entries.is_empty() {
            return Ok(Vec::new());
        }

        // 批量写入本地 WAL（同步等待 fsync，确保 read_from 立即可见）
        let mut wal_entries = entries.to_vec();
        for e in &mut wal_entries {
            e.checksum = e.compute_checksum();
        }

        // 【统一钩子体系】⑤ 攒批前 → before_batch（批量组装前的观测点/计时起点）。
        // 与 after_batch 成对：测"一批从攒批到复制完成的总耗时"。
        Self::run_hook_on_first(&self.hook_registry, &wal_entries, |reg, hctx| {
            reg.run_before_batch(hctx);
        });

        // 【统一钩子体系】④ WAL 落盘前 → before_wal（最后一个"还没落盘"的观测点）。
        // 与 after_wal 成对：要测"WAL 写入耗时"就 override before_wal + after_wal。
        Self::run_hook_on_all(&self.hook_registry, &wal_entries, |reg, hctx| {
            reg.run_before_wal(hctx);
        });

        let lsns = self.wal.write_batch_sync(wal_entries.clone())?;

        // 【统一钩子体系】④ WAL 落盘后、Raft 复制前 → after_wal。
        // 热区注册、审计取值（读 Old + 组 New）挂这：此时数据还没被 apply 覆盖，
        // 读旧值的时机天然正确。不可失败（观测/注册，不阻断主路径）。
        Self::run_hook_on_all(&self.hook_registry, &wal_entries, |reg, hctx| {
            reg.run_after_wal(hctx);
        });

        // 触发 Raft 复制（使用调用方指定的 ack_level——AckLevel 枚举仅有
        // Majority/Parallel/LeaderOnly 三种变体，调用方传入值即为最终值）
        let ack = ack_level;
        // ⑤ on_batch（Raft flow）——始终走旧 hook。
        // Raft 复制是关键路径、不易平替；registry 暂不接管 on_batch（RaftFlowHook
        // 适配器预留给后续全量迁移）。after_wal 已在上面经 registry 叠加触发。
        let result = self
            .hook
            .on_batch_flushed(&wal_entries, ack)
            .map(|_| ())
            .map_err(|e| {
                crate::error::PksError::Internal(format!("Raft replication failed: {}", e))
            });

        // 【统一钩子体系】⑤ 攒批后 → after_batch（批量已发出、完成前的观测终点）。
        Self::run_hook_on_first(&self.hook_registry, &wal_entries, |reg, hctx| {
            reg.run_after_batch(hctx, &result);
        });

        result?;
        Ok(lsns)
    }

    fn read_from(&self, start_lsn: u64) -> PksResult<Vec<WalEntry>> {
        // 从本地 WAL 文件读取（跳过已截断的部分）
        use crate::storage::wal::reader::WalReader;
        let truncate_point = self.last_lsn().saturating_sub(1); // 简化：不追踪精确截断点
        if start_lsn < truncate_point {
            tracing::warn!(
                start_lsn,
                truncate_point,
                "sharedwal read_from start_lsn may already be truncated"
            );
        }
        let reader = WalReader::open(&self.wal_path)?;
        reader
            .filter(|r| r.as_ref().map(|e| e.lsn.0 >= start_lsn).unwrap_or(true))
            .collect::<Result<Vec<_>, _>>()
            .map_err(|e| crate::error::PksError::Internal(format!("WAL read failed: {}", e)))
    }

    fn read_last(&self, n: usize) -> PksResult<Vec<WalEntry>> {
        let start = self.last_lsn().saturating_sub(n as u64 - 1);
        self.read_from(start)
    }

    fn truncate(&self, _below_lsn: u64) -> PksResult<()> {
        // 本地 WAL 截断由 GroupCommitWal 内部管理（基于 checkpoint）
        // Phase 3 完整实现需对接 checkpoint 机制
        tracing::debug!(
            below_lsn = _below_lsn,
            last_lsn = self.last_lsn(),
            "localsharedwal truncate (actual truncation handled by checkpoint)"
        );
        Ok(())
    }

    fn last_lsn(&self) -> u64 {
        // current_lsn 返回下一个待分配的 LSN（从 1 开始）。
        // last_lsn 语义是「最后一条已分配的 LSN」，即 current_lsn - 1；
        // 无条目时 current_lsn=1 → 返回 0（表示无已分配 LSN）。
        self.wal.current_lsn().saturating_sub(1)
    }

    fn is_leader(&self) -> bool {
        self.hook.is_leader()
    }

    fn leader_addr(&self) -> Option<std::net::SocketAddr> {
        self.hook.leader_addr()
    }
}

// ────────────────── 覆盖测试 ──────────────────

#[cfg(test)]
mod local_shared_wal_tests {
    use super::*;
    use crate::storage::wal::GroupCommitWal;
    use std::sync::Arc;
    use tempfile::TempDir;

    /// single_node 构造：inner() 返回底层 WAL，ack 默认 LeaderOnly 语义
    #[test]
    fn single_node_construction() {
        let dir = TempDir::new().unwrap();
        let wal = Arc::new(GroupCommitWal::new(
            crate::storage::wal::WalConfig::new(dir.path().join("wal.log")),
        ).expect("wal"));
        let local = LocalSharedWal::single_node(Arc::clone(&wal), dir.path().join("wal.log"));
        // inner() 与构造传入的是同一 WAL
        assert!(std::sync::Arc::ptr_eq(&wal, local.inner()));
    }

    /// with_hook_registry：builder 链式返回 Self（注册后 inner 仍可用）
    #[test]
    fn with_hook_registry_chain() {
        let dir = TempDir::new().unwrap();
        let wal = Arc::new(GroupCommitWal::new(
            crate::storage::wal::WalConfig::new(dir.path().join("wal.log")),
        ).expect("wal"));
        let reg = Arc::new(crate::hooks::HookRegistry::new());
        let local = LocalSharedWal::single_node(Arc::clone(&wal), dir.path().join("wal.log"))
            .with_hook_registry(reg);
        assert!(std::sync::Arc::ptr_eq(&wal, local.inner()));
    }

    /// new 全参构造：自定义 hook + ack level
    #[test]
    fn full_construction_with_custom_hook() {
        let dir = TempDir::new().unwrap();
        let wal = Arc::new(GroupCommitWal::new(
            crate::storage::wal::WalConfig::new(dir.path().join("wal.log")),
        ).expect("wal"));
        let hook = Arc::new(crate::distributed::wal_hook::NoopReplicationHook);
        let local = LocalSharedWal::new(
            Arc::clone(&wal),
            hook,
            crate::distributed::types::AckLevel::Majority,
            dir.path().join("wal.log"),
        );
        assert!(std::sync::Arc::ptr_eq(&wal, local.inner()));
    }
}
