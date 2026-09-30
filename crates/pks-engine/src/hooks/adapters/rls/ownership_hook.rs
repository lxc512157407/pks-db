use super::*;
/// 归属闸门钩子（默认行级安全写侧强制点）。
///
/// 与 [`RlsHook`]（自定义谓词策略）互补并存：本钩子完全由
/// [`crate::auth::owner_stamp::owner_read_decision`] 的三档语义驱动，
/// 无 per-table 配置——schema 有归属列即保护。
///
/// # 按 op 区分 owner 来源（D1 修正）
///
/// - **Insert**（含 replace 复用 Insert op）：新 key（无现有行）放行——归属章
///   已在上游盖好（executor insert.rs / remote_backend 入口，均在闸门前）；
///   已有 key = 覆盖写 → 现有行 owner 必须匹配（B8：防 key 碰撞覆写提权）。
/// - **Update/Delete**：现有行 owner 必须匹配；行不存在放行（存储层自然 no-op，
///   无可保护对象）。
///
/// # 拒绝文案
///
/// 统一 [`crate::auth::DENY_OR_MISSING`]（D6：不泄露行存在性）。
pub struct OwnershipGateHook {
    resolver: std::sync::Arc<dyn RowOwnerResolver>,
    /// 表 → 是否含归属列（schema 探针；builder 注入 `storage.table_has_field`）。
    schema_probe: std::sync::Arc<dyn Fn(&str) -> bool + Send + Sync>,
}

impl OwnershipGateHook {
    pub fn new(
        resolver: std::sync::Arc<dyn RowOwnerResolver>,
        schema_probe: std::sync::Arc<dyn Fn(&str) -> bool + Send + Sync>,
    ) -> Self {
        Self {
            resolver,
            schema_probe,
        }
    }

    /// 单条判定核心（`expected` = 决策注入的身份组 owner 值集合）。
    ///
    /// 组语义（P1a）：`owner ∈ group`（单元素组 = v1 等值语义）。跨组拒绝
    /// 文案不变（DENY_OR_MISSING 防预言机）。
    fn judge(&self, table: &str, key: i64, expected: &[String]) -> GateAction {
        match self.resolver.lookup_row(table, key) {
            // 查询不可区分（兼容实现）或行不存在：Insert 新行（章已盖）/
            // Update-Delete no-op → 放行。
            None | Some(RowOwnerLookup::Missing) => GateAction::Continue,
            // 行存在但归属 NULL（存量孤儿行）：fail-closed（仅超管可触碰，
            // 超管已在决策层 Skip 不会到这里）。
            Some(RowOwnerLookup::NullOwner) => GateAction::ShortCircuit(Err(
                PksError::PermissionDenied(crate::auth::DENY_OR_MISSING.into()),
            )),
            // 行存在且有归属：字节精确组判定（成员比较无大小写折叠/归一化——
            // B10 在此侧天然成立；组内互通 = 读写全互通定案）。
            Some(RowOwnerLookup::Owner(owner)) => {
                let in_group = owner
                    .as_str()
                    .is_some_and(|actual| expected.iter().any(|e| e == actual));
                if in_group {
                    GateAction::Continue
                } else {
                    GateAction::ShortCircuit(Err(PksError::PermissionDenied(
                        crate::auth::DENY_OR_MISSING.into(),
                    )))
                }
            }
        }
    }
}

impl PksHook for OwnershipGateHook {
    fn name(&self) -> &'static str {
        "ownership"
    }

    fn before_gate(&self, ctx: &HookCtx) -> GateAction {
        let has_col = (self.schema_probe)(&ctx.table);
        match crate::auth::owner_read_decision(&ctx.table, has_col, ctx.principal.as_deref()) {
            crate::auth::OwnerReadDecision::Skip => GateAction::Continue,
            crate::auth::OwnerReadDecision::DenyAll => GateAction::ShortCircuit(Err(
                PksError::PermissionDenied(crate::auth::DENY_OR_MISSING.into()),
            )),
            crate::auth::OwnerReadDecision::Inject(group) => {
                self.judge(&ctx.table, ctx.key, &group)
            }
        }
    }

    fn before_gate_many(&self, entries: &[WalEntry]) -> GateAction {
        if entries.is_empty() {
            return GateAction::Continue;
        }
        let first = &entries[0];
        // 异构批量防御（与 AuthzHook/RlsHook 同语义）。
        for e in entries.iter().skip(1) {
            if e.table != first.table || e.op_type != first.op_type {
                return GateAction::ShortCircuit(Err(PksError::PermissionDenied(
                    crate::auth::DENY_OR_MISSING.into(),
                )));
            }
        }
        let has_col = (self.schema_probe)(&first.table);
        // principal 从 task-local（WalEntry 无 principal 字段；批量闸门构造点
        // 与请求同 task）。决策短路顺序：Skip/DenyAll 不依赖 principal。
        let principal = crate::auth::principal_context::current();
        match crate::auth::owner_read_decision(&first.table, has_col, principal.as_ref()) {
            crate::auth::OwnerReadDecision::Skip => GateAction::Continue,
            crate::auth::OwnerReadDecision::DenyAll => GateAction::ShortCircuit(Err(
                PksError::PermissionDenied(crate::auth::DENY_OR_MISSING.into()),
            )),
            crate::auth::OwnerReadDecision::Inject(group) => {
                // 批量逐条三态判定（resolver lookup_row O(1)/行；无逐行 IO 放大）。
                // 组语义：owner ∈ group（单元素组 = v1 等值语义）。
                for (i, entry) in entries.iter().enumerate() {
                    match self.resolver.lookup_row(&first.table, entry.key) {
                        None | Some(RowOwnerLookup::Missing) => continue,
                        Some(RowOwnerLookup::NullOwner) => {
                            return GateAction::ShortCircuit(Err(PksError::PermissionDenied(
                                pks_common::i18n::msg(
                                    "{0} (table={1}, key={2}, row {3}/{4}: existing row has no owner)",
                                    &[
                                        crate::auth::DENY_OR_MISSING,
                                        &first.table,
                                        &entry.key.to_string(),
                                        &(i + 1).to_string(),
                                        &entries.len().to_string(),
                                    ],
                                ),
                            )));
                        }
                        Some(RowOwnerLookup::Owner(actual)) => {
                            let in_group = actual
                                .as_str()
                                .is_some_and(|a| group.iter().any(|e| e == a));
                            if !in_group {
                                return GateAction::ShortCircuit(Err(PksError::PermissionDenied(
                                    pks_common::i18n::msg(
                                        "{0} (table={1}, key={2}, row {3}/{4})",
                                        &[
                                            crate::auth::DENY_OR_MISSING,
                                            &first.table,
                                            &entry.key.to_string(),
                                            &(i + 1).to_string(),
                                            &entries.len().to_string(),
                                        ],
                                    ),
                                )));
                            }
                        }
                    }
                }
                GateAction::Continue
            }
        }
    }
}
