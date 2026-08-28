/// MCP 管理/运维工具方法
///
/// 本模块包含 McpServer 的管理类工具方法：
/// - call_create_table：创建表（解析字段定义）
/// - call_list_tables：列出所有表及其 schema
/// - call_get_stats：获取数据库统计信息
/// - call_admin：管理操作（backup/restore）
use crate::entity::EntityDef;
use crate::protocol::{DsqpOperation, DsqpRequest};
use serde_json::{Value, json};
impl super::McpServer {
    // ════════════════════════════════════════════════════════════════════
    //  管理工具
    // ════════════════════════════════════════════════════════════════════

    /// create_table：创建表
    pub fn call_create_table(&self, args: &Value) -> Result<String, String> {
        let table_name = args
            .get("table_name")
            .and_then(|v| v.as_str())
            .ok_or("missing table_name")?;

        let fields_arr = args
            .get("fields")
            .and_then(|v| v.as_array())
            .ok_or("missing fields array")?;

        let mut fields = Vec::new();
        for f in fields_arr {
            let name = f
                .get("name")
                .and_then(|v| v.as_str())
                .ok_or("field missing name")?;
            let ft_str = f
                .get("field_type")
                .and_then(|v| v.as_str())
                .ok_or("field missing field_type")?;
            let field_type = match ft_str.to_lowercase().as_str() {
                "i64" | "int64" | "int" => crate::entity::FieldType::I64,
                "f64" | "float64" | "float" => crate::entity::FieldType::F64,
                "string" | "str" => crate::entity::FieldType::String,
                "bool" | "boolean" => crate::entity::FieldType::Bool,
                "bytes" | "binary" => crate::entity::FieldType::Bytes,
                _ => return Err(format!("unknown field_type: {}", ft_str)),
            };
            fields.push(crate::entity::FieldDef {
                name: name.to_string(),
                field_type,
                primary_key: f
                    .get("primary_key")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false),
                nullable: f.get("nullable").and_then(|v| v.as_bool()).unwrap_or(false),
                sensitive: f
                    .get("sensitive")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false),
                hidden: f.get("hidden").and_then(|v| v.as_bool()).unwrap_or(false),
                indexed: f.get("indexed").and_then(|v| v.as_bool()).unwrap_or(false),
                zone_map: f.get("zone_map").and_then(|v| v.as_bool()).unwrap_or(false),
                embed: f.get("embed").and_then(|v| v.as_bool()).unwrap_or(false),
                ..Default::default()
            });
        }

        // 可选 relations 数组（plan31 2.3 补）：声明外键关联 → RelationGraph 出边，
        // ER 图页/跨表 join 路径的数据源。缺失 = 无关联（向后兼容）。
        // access 三档 auto/explicit/private（默认 auto）；key 必须是本表已声明
        // 字段（防手滑），target_table 允许前向引用（先建从表后建主表）。
        let mut relations = std::collections::HashMap::new();
        if let Some(rel_arr) = args.get("relations").and_then(|v| v.as_array()) {
            let field_names: std::collections::HashSet<&str> =
                fields.iter().map(|f| f.name.as_str()).collect();
            for r in rel_arr {
                let target_table = r
                    .get("target_table")
                    .and_then(|v| v.as_str())
                    .ok_or("relation missing target_table")?;
                let key = r
                    .get("key")
                    .and_then(|v| v.as_str())
                    .ok_or("relation missing key (source field)")?;
                let target_key = r
                    .get("target_key")
                    .and_then(|v| v.as_str())
                    .ok_or("relation missing target_key")?;
                if !field_names.contains(key) {
                    return Err(format!(
                        "relation key '{}' is not a declared field of table '{}'",
                        key, table_name
                    ));
                }
                let access = match r.get("access").and_then(|v| v.as_str()) {
                    None => crate::entity::relation::AccessLevel::Auto,
                    Some(s) if s.eq_ignore_ascii_case("auto") => {
                        crate::entity::relation::AccessLevel::Auto
                    }
                    Some(s) if s.eq_ignore_ascii_case("explicit") => {
                        crate::entity::relation::AccessLevel::Explicit
                    }
                    Some(s) if s.eq_ignore_ascii_case("private") => {
                        crate::entity::relation::AccessLevel::Private
                    }
                    Some(s) => {
                        return Err(format!(
                            "unknown relation access '{}'. Expected one of: auto|explicit|private",
                            s
                        ))
                    }
                };
                let name = r
                    .get("name")
                    .and_then(|v| v.as_str())
                    .map(|s| s.to_string())
                    .unwrap_or_else(|| format!("rel_{}_{}", key, target_table));
                relations.insert(
                    name,
                    crate::entity::relation::RelationDef {
                        target_table: target_table.to_string(),
                        key: key.to_string(),
                        target_key: target_key.to_string(),
                        access,
                    },
                );
            }
        }

        let entity = EntityDef {
            table_name: table_name.to_string(),
            fields,
            relations,
            ..Default::default()
        };

        self.db.create_table(entity).map_err(|e| e.to_string())?;
        Ok(json!({
            "status": "ok",
            "table": table_name,
            "fields": fields_arr.len(),
            "relations": args.get("relations").and_then(|v| v.as_array()).map(|a| a.len()).unwrap_or(0),
        })
        .to_string())
    }

    /// list_tables：列出所有表
    pub fn call_list_tables(&self) -> Result<String, String> {
        let tables = self.db.list_tables();
        let table_info: Vec<Value> = tables
            .iter()
            .map(|t| {
                if let Some(entity) = self.db.get_entity(t) {
                    let fields: Vec<Value> = entity
                        .fields
                        .iter()
                        .map(|f| {
                            json!({
                                "name": f.name,
                                "type": f.field_type,
                                "primary_key": f.primary_key,
                                "nullable": f.nullable,
                                "sensitive": f.sensitive,
                                "hidden": f.hidden,
                                "indexed": f.indexed,
                                "embed": f.embed
                            })
                        })
                        .collect();
                    json!({
                        "name": t,
                        "fields": fields,
                        "primary_key": entity.primary_key().map(|pk| pk.name.clone())
                    })
                } else {
                    json!({ "name": t, "fields": [] })
                }
            })
            .collect();
        Ok(json!({ "tables": table_info }).to_string())
    }

    /// get_stats：获取数据库统计信息
    pub fn call_get_stats(&self) -> Result<String, String> {
        let cache = self.db.cache_stats();
        let tables = self.db.list_tables();
        Ok(json!({
            "tables": tables,
            "table_count": tables.len(),
            "cache": {
                "entries": cache.entries,
                "total_hits": cache.total_hits
            }
        })
        .to_string())
    }

    /// admin：管理操作（v1.6 S3 双通道共享动作层）
    ///
    /// 动作清单：
    /// - create_table / list_tables / get_stats
    /// - get_intent_policy / set_intent_policy
    /// - add_intent_label / revoke_intent_label
    /// - backup / restore
    ///
    /// 闸门：
    /// - `admin_enabled == false` → 直接返回错误
    /// - 超管校验由执行器层 `execute_admin` 负责
    pub fn call_admin(&self, args: &Value) -> Result<String, String> {
        // v1.6 S3：admin_enabled 闸门（默认 false）。
        // 错误码口径与 DSQP 通道一致：OPERATION_NOT_SUPPORTED（spec §8）
        if !self.db.admin_enabled {
            return Err(
                "operation_not_supported: admin operations are disabled \
                 (set admin_enabled=true in config)"
                    .into(),
            );
        }

        let action = args
            .get("action")
            .and_then(|v| v.as_str())
            .ok_or("missing 'action' field. Expected one of: create_table|list_tables|get_stats|get_intent_policy|set_intent_policy|add_intent_label|revoke_intent_label|backup|restore|set_approval_ticket|revoke_approval_ticket|list_approval_tickets")?;

        // 路径校验：backup / restore 必须在 MCP 层做第一次校验
        if matches!(action, "backup" | "restore") {
            let path = args.get("path").and_then(|v| v.as_str()).unwrap_or("");
            crate::protocol::validate::validate_backup_path(path).map_err(|e| e.to_string())?;
        }

        // v1.6 S3：通过 DSQP Admin 协议通道走共享动作层（两入口一实现，D5）
        // F2 同口径补遗：meta 意图容器必须透传——此前 call_admin 只带
        // action+data，admin backup/restore 的意图声明（meta.why）在闸门
        // 眼里不存在，挑战-响应链对 admin 通道整体失效。
        let meta: Option<crate::protocol::request::RequestMeta> = match args.get("meta") {
            Some(m) => match serde_json::from_value(m.clone()) {
                Ok(meta) => Some(meta),
                Err(e) => {
                    return Err(format!(
                        "invalid_request: invalid meta ({e}); expected \
                         {{why, approval, confirm_token, note}}"
                    ));
                }
            },
            None => None,
        };
        // data 剥离 meta：meta 是协议容器（闸门从 req.meta 读），混进 data 会
        // 进入挑战指纹——确认重发携带 confirm_token 后指纹必变（CONFIRM_INVALID）
        let mut data = args.clone();
        if let Some(obj) = data.as_object_mut() {
            obj.remove("meta");
        }
        let req = DsqpRequest {
            operation: DsqpOperation::Admin,
            action: Some(action.to_string()),
            data,
            meta,
            ..Default::default()
        };

        let resp = self.db.execute(&req).map_err(|e| e.to_string())?;
        serde_json::to_string_pretty(&resp).map_err(|e| e.to_string())
    }
}
