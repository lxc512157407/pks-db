use super::util::capture_old_new;
use crate::hooks::{HookCtx, PksHook};
use std::sync::Arc;

// ── CDC 钩子（after_wal，D9 跨节点变更事件流）──────────────────────────

/// CDC 钩子：在 `after_wal` 把数据变更（含真实 New Value 载荷）投递到 CDC 管理器。
///
/// **为何用钩子而非独立的 WAL 转换路径**：原 CDC 管道（`runtime.rs` cdc_cb）从
/// `WalEntry` 转换事件，但 WAL 不存完整行——`CdcEvent.after` 恒空。`after_wal` 钩子
/// 挂载点在数据被 apply 覆盖前，通过 `ctx.values` 拿到真实新值。这与
/// `AuditValueHook` 是同一时机、同一捕获逻辑——故共享 `capture_old_new` helper。
///
/// **统一入库**：CDC 变更走与审计相同的 PksHook 管道，不另起旁路，符合插件优先范式。
/// 管理器经 builder 注入；未注入时本钩子 no-op（cdc_enabled=false 场景）。
pub struct CdcHook {
    cdc_manager: Arc<crate::distributed::cdc::DistributedCdcManager>,
    /// Old Value 捕获用的存储后端（与 AuditValueHook 同源）。
    storage: Arc<dyn crate::storage::pks_backend::StorageBackend>,
}

impl CdcHook {
    pub fn new(
        cdc_manager: Arc<crate::distributed::cdc::DistributedCdcManager>,
        storage: Arc<dyn crate::storage::pks_backend::StorageBackend>,
    ) -> Self {
        Self {
            cdc_manager,
            storage,
        }
    }
}

impl PksHook for CdcHook {
    fn name(&self) -> &'static str {
        "cdc"
    }
    fn after_wal(&self, ctx: &HookCtx) {
        use crate::protocol::event::{ChangeEvent, ChangeEventType};
        use crate::storage::wal::WalOpType;
        // 仅 Insert/Update/Delete 产生变更事件；DDL/事务控制跳过。
        let change_type = match ctx.op_type {
            WalOpType::Insert => ChangeEventType::Insert,
            WalOpType::Update => ChangeEventType::Update,
            WalOpType::Delete => ChangeEventType::Delete,
            _ => return,
        };
        // D9：复用公共捕获——拿真实 New Value 作 after 载荷（WAL 路径拿不到的）。
        // Delete 的 after 用 Old Value（被删行），便于消费者知道删了什么。
        let (old_value, new_value) = capture_old_new(ctx, &self.storage);
        let data: std::collections::HashMap<String, serde_json::Value> = new_value
            .or(old_value)
            .map(|v| match v {
                serde_json::Value::Object(map) => map.into_iter().collect(),
                other => {
                    let mut m = std::collections::HashMap::new();
                    m.insert("value".to_string(), other);
                    m
                }
            })
            .unwrap_or_default();
        let event = ChangeEvent {
            event_type: change_type,
            table: ctx.table.clone(),
            id: ctx.key,
            data,
            timestamp: ctx.lsn.unwrap_or_else(|| {
                use std::time::{SystemTime, UNIX_EPOCH};
                SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .map(|d| d.as_millis() as u64)
                    .unwrap_or(0)
            }),
        };
        // 投递到本地 observer（供本节点 CdcStream 消费者拉取）。
        self.cdc_manager.dispatch_local(event);
    }
}

#[cfg(test)]
mod coverage_tests {
    use super::*;
    use crate::distributed::cdc::DistributedCdcManager;
    use crate::distributed::types::NodeId;
    use crate::hooks::HookCtx;
    use crate::protocol::event::ChangeEventType;
    use crate::storage::observer::ObserverSystem;
    use crate::storage::pks_backend::types::SmallStr;
    use crate::storage::pks_backend::{CompactValue, Row};
    use crate::storage::wal::WalOpType;
    use std::collections::HashMap;

    /// DML 三型事件分发 + Delete 的 after=Old Value + DDL 早退 + lsn 兜底。
    #[test]
    fn cdc_hook_dispatch_matrix() {
        let mgr = Arc::new(DistributedCdcManager::new(NodeId::new(1)));
        let obs = Arc::new(ObserverSystem::new());
        mgr.set_local_observer(Arc::clone(&obs));
        assert_eq!(hook_name(), "cdc");

        // Insert：data 来自 ctx.values（col_N 包装），timestamp 用 ctx.lsn
        let storage = super::super::tests::StorageGetMock::empty();
        let hook = CdcHook::new(Arc::clone(&mgr), storage);
        let mut c = HookCtx::request(WalOpType::Insert, "users", 7);
        c.values = Some(vec![CompactValue::SmallStr(SmallStr::new("v").unwrap())]);
        c.lsn = Some(100);
        hook.after_wal(&c);
        let buffered = obs.pull_events("users", 0, 10);
        assert_eq!(buffered.len(), 1, "Insert 应投递 1 条事件");
        assert!(matches!(buffered[0].event_type, ChangeEventType::Insert));
        assert_eq!(buffered[0].id, 7);
        assert_eq!(buffered[0].timestamp, 100);
        assert_eq!(buffered[0].data["col_0"], serde_json::json!("v"));

        // Delete：无新值，data 用 Old Value（storage 预置被删行）
        let fields: Arc<Vec<String>> = Arc::new(vec!["id".into(), "name".into()]);
        let row = Row::with_shared_fields(
            7,
            fields,
            vec![
                CompactValue::I64(7),
                CompactValue::SmallStr(SmallStr::new("alice").unwrap()),
            ]
            .into(),
        );
        let mut rows = HashMap::new();
        rows.insert(("users".to_string(), 7), Arc::new(row));
        let storage = Arc::new(super::super::tests::StorageGetMock {
            rows,
            fail_get: false,
            scan_rows: vec![],
        });
        let hook = CdcHook::new(Arc::clone(&mgr), storage);
        let c = HookCtx::request(WalOpType::Delete, "users", 7); // lsn=None
        hook.after_wal(&c);
        let buffered = obs.pull_events("users", 0, 10);
        assert_eq!(buffered.len(), 2, "Delete 应投递第 2 条事件");
        assert!(matches!(buffered[1].event_type, ChangeEventType::Delete));
        assert_eq!(
            buffered[1].data["name"], serde_json::json!("alice"),
            "Delete 的 after 应取被删行 Old Value"
        );
        assert!(
            buffered[1].timestamp > 0,
            "lsn None 应兜底系统时间戳"
        );

        // Checkpoint（DDL/事务控制）：早退零事件
        let hook = CdcHook::new(Arc::clone(&mgr), super::super::tests::StorageGetMock::empty());
        hook.after_wal(&HookCtx::request(WalOpType::Checkpoint, "users", 1));
        assert_eq!(
            obs.pull_events("users", 0, 10).len(),
            2,
            "DDL 早退不应产生新事件"
        );
    }

    fn hook_name() -> &'static str {
        let storage = super::super::tests::StorageGetMock::empty();
        let mgr = Arc::new(DistributedCdcManager::new(NodeId::new(1)));
        CdcHook::new(mgr, storage).name()
    }
}
