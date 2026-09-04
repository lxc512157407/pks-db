use crate::hooks::{HookCtx, PksHook};
use std::sync::Arc;

// ── 热区注册钩子（架构目标：热区注册提到 after_wal）──────────────────

/// 热区注册钩子：在 `after_wal` 把刚写入的 (table, key) 注册进热区。
///
/// 架构目标（architecture.md）：热区注册从 PaxBackend 深处（每个 insert/update/delete
/// 内部）提至 `after_wal` 钩子——写入瞬间（WAL 落盘后）即注册，读路径直接命中热区
/// 不必穿透到 PaxBackend。
///
/// **幂等性**：PaxBackend 深处的 `register` 调用保留（register 只刷新 ref/TTL，
/// 重复调用无害）；本钩子是叠加触发，两条路径都注册保证热区不漏。
pub struct HotRegionHook {
    hot_region: Arc<crate::storage::pax_backend::hot_region::HotRegionManager>,
}

impl HotRegionHook {
    pub fn new(hot_region: Arc<crate::storage::pax_backend::hot_region::HotRegionManager>) -> Self {
        Self { hot_region }
    }
}

impl PksHook for HotRegionHook {
    fn name(&self) -> &'static str {
        "hot_region"
    }
    fn after_wal(&self, ctx: &HookCtx) {
        // 仅对用户数据写（Insert/Update/Delete）注册；DDL/Checkpoint/事务控制等跳过。
        use crate::storage::wal::WalOpType;
        match ctx.op_type {
            WalOpType::Insert | WalOpType::Update | WalOpType::Delete => {
                self.hot_region.register(&ctx.table, ctx.key);
            }
            _ => {}
        }
    }
}
