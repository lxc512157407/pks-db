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
