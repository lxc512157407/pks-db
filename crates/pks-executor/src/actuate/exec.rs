//! 动作执行主入口（自 actuate.rs 1:1 下沉）：execute_actuate + 审计表保障。

use super::super::DsqpExecutor;
use super::super::actuate_helpers::now_secs;
use crate::error::{PksError, PksResult};
use crate::protocol::{DsqpRequest, DsqpResponse};
use serde_json::{Value, json};
use std::collections::HashMap;

use super::{ACTUATE_WHITELIST_RUNTIME, ActionType};

impl DsqpExecutor {

    pub fn execute_actuate(&self, req: &DsqpRequest) -> PksResult<DsqpResponse> {
        let action_type = req
            .data
            .get("action_type")
            .and_then(|v| v.as_str())
            .unwrap_or("trigger");

        let target = req
            .data
            .get("target")
            .and_then(|v| v.as_str())
            .ok_or_else(|| PksError::ValidationError("Actuate requires the target field".into()))?;

        // B72: 入口统一鉴权 — 所有 actuate 类型都必须通过 target 安全校验
        Self::validate_actuate_target(target)?;

        // §10.3.2 第一层：action 白名单（部署配置 PKS_ACTUATE_WHITELIST；
        // 未配置默认全开放）。白名单按 spec 的 action 轴（MCP 面 action 字段
        // 映射 action_type：send→notify、http_request→webhook 等），target
        // 轴的字符注入校验已在上方完成。
        let wire_action = req
            .data
            .get("action")
            .and_then(|v| v.as_str())
            .unwrap_or(action_type);
        if !Self::actuate_whitelist_allows(wire_action) {
            return Err(PksError::PermissionDenied(format!(
                "action '{}' is not in the actuate whitelist (PKS_ACTUATE_WHITELIST)",
                wire_action
            )));
        }

        let payload = req.data.get("payload").cloned().unwrap_or(Value::Null);

        // spec §10.3.2：actuate params 的 JSON 不超过 10KB（防超大参数 DoS）
        const MAX_ACTUATE_PARAMS_BYTES: usize = 10 * 1024;
        if serde_json::to_vec(&payload).map(|v| v.len()).unwrap_or(0) > MAX_ACTUATE_PARAMS_BYTES
        {
            return Err(PksError::ValidationError(format!(
                "actuate params exceed 10KB limit ({} bytes); reduce payload size",
                serde_json::to_vec(&payload).map(|v| v.len()).unwrap_or(0)
            )));
        }

        let action = ActionType::from_str(action_type);
        let result = match action {
            ActionType::Webhook => self.execute_webhook(target, &payload)?,
            ActionType::Trigger => self.execute_trigger(target, &payload)?,
            ActionType::Notification => self.execute_notify(target, &payload)?,
            ActionType::Script => self.execute_script(target, &payload)?,
        };

        Ok(DsqpResponse {
            status: "success".into(),
            data: vec![HashMap::from([
                ("status".into(), json!("ok")),
                ("action_type".into(), json!(action_type)),
                ("target".into(), json!(target)),
                ("result".into(), result),
            ])],
            total: Some(1),
            operation: "actuate".into(),
            table: req.table.clone(),
            error: None,
            error_code: None,
            ..Default::default()
        })
    }

    /// actuate 内部日志表懒建（仿 __agent_memory 模式）：三类落表动作
    /// （notification_log / trigger_log / script_log）在新库首用即建——
    /// 此前直接 storage.insert，冷库首条 actuate 报 TABLE_NOT_FOUND。
    /// `string_cols` 为字符串列名（id PK i64 自动加，fired 布尔列可空传）。
    pub(crate) fn ensure_actuate_log_table(
        &self,
        table: &str,
        string_cols: &[&str],
        bool_cols: &[&str],
        i64_cols: &[&str],
    ) -> PksResult<()> {
        if self.entity_graph.get(table).is_none()
            && !self.storage.list_tables()?.contains(&table.to_string())
        {
            let mut fields = vec![crate::entity::FieldDef {
                name: "id".into(),
                field_type: crate::entity::FieldType::I64,
                primary_key: true,
                ..Default::default()
            }];
            for c in string_cols {
                fields.push(crate::entity::FieldDef {
                    name: (*c).into(),
                    field_type: crate::entity::FieldType::String,
                    ..Default::default()
                });
            }
            for c in bool_cols {
                fields.push(crate::entity::FieldDef {
                    name: (*c).into(),
                    field_type: crate::entity::FieldType::Bool,
                    ..Default::default()
                });
            }
            for c in i64_cols {
                fields.push(crate::entity::FieldDef {
                    name: (*c).into(),
                    field_type: crate::entity::FieldType::I64,
                    ..Default::default()
                });
            }
            let entity = crate::entity::EntityDef {
                table_name: table.into(),
                fields,
                ..Default::default()
            };
            self.storage.create_table(&entity)?;
            self.entity_graph.insert(entity.table_name.clone(), entity);
        }
        Ok(())
    }
}
