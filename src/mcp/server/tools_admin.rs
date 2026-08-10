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

        let entity = EntityDef {
            table_name: table_name.to_string(),
            fields,
            ..Default::default()
        };

        self.db.create_table(entity).map_err(|e| e.to_string())?;
        Ok(json!({ "status": "ok", "table": table_name, "fields": fields_arr.len() }).to_string())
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

    /// admin：管理操作（backup/restore）
    pub fn call_admin(&self, args: &Value) -> Result<String, String> {
        let action = args
            .get("action")
            .and_then(|v| v.as_str())
            .ok_or("missing 'action' field. Expected: backup|restore")?;
        let path = args.get("path").and_then(|v| v.as_str()).unwrap_or("");

        // 🟠-2 修复（batch 12 审计）：backup/restore 路径必须在 MCP 层做第一次校验，
        // 防止恶意路径遍历（如 "../../../etc/passwd"）绕过后续执行器逻辑。
        // validate_backup_path 会拒绝 .. / 绝对路径 / null 字节 + 强制 .pksb 扩展名。
        if matches!(action, "backup" | "restore") {
            crate::protocol::validate::validate_backup_path(path).map_err(|e| e.to_string())?;
        }

        let operation = match action {
            "backup" => DsqpOperation::Backup,
            "restore" => DsqpOperation::Restore,
            _ => {
                return Err(format!(
                    "unknown admin action: '{}' (expected: backup|restore)",
                    action
                ));
            }
        };

        let req = DsqpRequest {
            operation,
            // EPMC-002 修复：执行器读 backup_path（非 data.path）。原写 data.path 导致
            // execute_backup/restore 拿不到路径必报错，且连带绕过 validate_backup_path 路径校验。
            backup_path: Some(path.to_string()),
            ..Default::default()
        };

        let resp = self.db.execute(&req).map_err(|e| e.to_string())?;
        serde_json::to_string_pretty(&resp).map_err(|e| e.to_string())
    }
}
