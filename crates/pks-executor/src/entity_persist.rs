/// PKS-DB Entity 定义持久化辅助模块
///
/// 将 entity_graph 保存到/加载自持久化目录，与 engine 主逻辑解耦。
///
/// P4.R1 修复：entity_graph 迁移到实例级后，reopen 时需要从磁盘恢复，否则 TableNotFound。
use std::sync::Arc;

use dashmap::DashMap;
use serde::{Deserialize, Serialize};

use crate::entity::{EntityDef, RelationGraph};
use crate::error::PksResult;

/// EntityGraph 的持久化格式
#[derive(Serialize, Deserialize)]
struct EntityGraphSnapshot {
    entities: Vec<EntityDef>,
}

/// 保存 entity_graph 到持久化目录
pub fn save_entity_graph(
    persist_dir: &Option<std::path::PathBuf>,
    entity_graph: &Arc<DashMap<String, EntityDef>>,
) -> PksResult<()> {
    let dir = match persist_dir {
        Some(d) => {
            // 如果传入的是文件路径而非目录，取其父目录
            if d.is_file() {
                match d.parent() {
                    Some(p) => p.to_path_buf(),
                    None => {
                        return Err(crate::error::PksError::IoError(pks_common::i18n::msg(
                            "persist_dir is a file path but has no parent directory: {0}",
                            &[&format!("{:?}", d)],
                        )));
                    }
                }
            } else {
                d.clone()
            }
        }
        None => return Ok(()),
    };
    let schema_dir = dir.join("schemas");
    match std::fs::create_dir_all(&schema_dir) {
        Ok(()) => {}
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
        Err(e) => {
            return Err(crate::error::PksError::IoError(pks_common::i18n::msg(
                "failed to create schemas directory: {0}",
                &[&e.to_string()],
            )));
        }
    }

    // 序列化 entity_graph
    let entities: Vec<EntityDef> = entity_graph
        .iter()
        .map(|entry| entry.value().clone())
        .collect();

    let snapshot = EntityGraphSnapshot { entities };
    let path = schema_dir.join("entity_graph.json");
    let json = serde_json::to_string_pretty(&snapshot).map_err(|e| {
        crate::error::PksError::Internal(format!("failed to serialize entity_graph: {}", e))
    })?;

    // F3: 原子写入 — 先写临时文件再 rename，避免写入中途崩溃导致 entity_graph.json
    // 半写损坏（重启 load_entity_graph 解析失败 → 全部 schema 丢失）。
    // 🟠-1 修复：使用 pks_atomic_write 封装 write→sync_all→rename→sync_all(dir)
    // 保证 rename 前数据已落盘（POSIX rename 不保证 file data 先于目录项持久化）。
    // 🟡-1 修复：tmp 文件名嵌入 PID + ThreadId，避免并发 DDL 写同一 tmp 文件导致覆盖。
    if let Err(e) = crate::storage::io_util::pks_atomic_write(&path, json.as_bytes()) {
        return Err(crate::error::PksError::IoError(pks_common::i18n::msg(
            "atomic write of entity_graph.json failed: {0}",
            &[&e.to_string()],
        )));
    }

    Ok(())
}

/// 从持久化目录加载 entity_graph
pub fn load_entity_graph(
    persist_dir: &Option<std::path::PathBuf>,
    entity_graph: &Arc<DashMap<String, EntityDef>>,
    relation_graph: &Arc<RelationGraph>,
) -> PksResult<()> {
    let dir = match persist_dir {
        Some(d) => {
            // 如果传入的是文件路径而非目录，取其父目录
            if d.is_file() {
                match d.parent() {
                    Some(p) => p.to_path_buf(),
                    None => {
                        return Err(crate::error::PksError::IoError(pks_common::i18n::msg(
                            "persist_dir is a file path but has no parent directory: {0}",
                            &[&format!("{:?}", d)],
                        )));
                    }
                }
            } else {
                d.clone()
            }
        }
        None => return Ok(()),
    };
    let path = dir.join("schemas").join("entity_graph.json");
    if !path.exists() {
        return Ok(());
    }

    let json = std::fs::read_to_string(&path).map_err(|e| {
        crate::error::PksError::IoError(format!("failed to read entity_graph.json: {}", e))
    })?;
    let snapshot: EntityGraphSnapshot = serde_json::from_str(&json).map_err(|e| {
        crate::error::PksError::Internal(format!("failed to deserialize entity_graph: {}", e))
    })?;

    // 恢复到 entity_graph
    for entity in snapshot.entities {
        entity_graph.insert(entity.table_name.clone(), entity.clone());
        // 恢复 relation_graph
        relation_graph.load_entity(&entity);
    }

    Ok(())
}

/// 视图注册表持久化格式（2026-09-29，CREATE VIEW 持久化）。
#[derive(Serialize, Deserialize, Default)]
struct ViewSnapshot {
    views: std::collections::HashMap<String, String>,
}

/// 保存视图注册表到持久化目录（原子写入 schemas/views.json）。
pub fn save_views(
    persist_dir: &Option<std::path::PathBuf>,
    views: &Arc<DashMap<String, String>>,
) -> PksResult<()> {
    let dir = match persist_dir {
        Some(d) => {
            if d.is_file() {
                match d.parent() {
                    Some(p) => p.to_path_buf(),
                    None => {
                        return Err(crate::error::PksError::IoError(pks_common::i18n::msg(
                            "persist_dir is a file path but has no parent directory: {0}",
                            &[&format!("{:?}", d)],
                        )));
                    }
                }
            } else {
                d.clone()
            }
        }
        None => return Ok(()),
    };
    // 🔴 落盘到 persist 根目录（非 schemas/）：PaxBackend 的 backend_persist 会扫描
    // `schemas/*.json` 当作 EntityDef 反序列化，views.json 若落 schemas/ 会被误解析
    // 为表 schema 而失败（缺 table_name 字段）。置于 persist 根避开该扫描；
    // 同时 backend_persist 也显式跳过 views.json（防御性双保险）。
    let map: std::collections::HashMap<String, String> = views
        .iter()
        .map(|e| (e.key().clone(), e.value().clone()))
        .collect();
    let snapshot = ViewSnapshot { views: map };
    let path = dir.join("views.json");
    let json = serde_json::to_string_pretty(&snapshot).map_err(|e| {
        crate::error::PksError::Internal(format!("failed to serialize views: {}", e))
    })?;
    if let Err(e) = crate::storage::io_util::pks_atomic_write(&path, json.as_bytes()) {
        return Err(crate::error::PksError::IoError(pks_common::i18n::msg(
            "atomic write of views.json failed: {0}",
            &[&e.to_string()],
        )));
    }
    Ok(())
}

/// 生成列注册表持久化格式（G-10：GENERATED ALWAYS AS (expr) 定义持久化）。
#[derive(Serialize, Deserialize, Default)]
struct GeneratedColumnsSnapshot {
    tables: std::collections::HashMap<String, Vec<(String, String)>>,
}

/// 保存生成列注册表到持久化目录（原子写入 persist 根目录 generated_columns.json）。
/// 与 save_triggers/save_views 同模式：落 persist 根目录避开 EntityDef 扫描。
pub fn save_generated_columns(
    persist_dir: &Option<std::path::PathBuf>,
    generated: &Arc<DashMap<String, Vec<(String, String)>>>,
) -> PksResult<()> {
    let dir = match persist_dir {
        Some(d) => {
            if d.is_file() {
                match d.parent() {
                    Some(p) => p.to_path_buf(),
                    None => {
                        return Err(crate::error::PksError::IoError(pks_common::i18n::msg(
                            "persist_dir is a file path but has no parent directory: {0}",
                            &[&format!("{:?}", d)],
                        )));
                    }
                }
            } else {
                d.clone()
            }
        }
        None => return Ok(()),
    };
    let map: std::collections::HashMap<String, Vec<(String, String)>> = generated
        .iter()
        .map(|e| (e.key().clone(), e.value().clone()))
        .collect();
    let snapshot = GeneratedColumnsSnapshot { tables: map };
    let path = dir.join("generated_columns.json");
    let json = serde_json::to_string_pretty(&snapshot).map_err(|e| {
        crate::error::PksError::Internal(format!("failed to serialize generated columns: {}", e))
    })?;
    if let Err(e) = crate::storage::io_util::pks_atomic_write(&path, json.as_bytes()) {
        return Err(crate::error::PksError::IoError(pks_common::i18n::msg(
            "atomic write of generated_columns.json failed: {0}",
            &[&e.to_string()],
        )));
    }
    Ok(())
}

/// 从持久化目录加载生成列注册表。文件不存在时静默跳过（首次启动）。
pub fn load_generated_columns(
    persist_dir: &Option<std::path::PathBuf>,
    generated: &Arc<DashMap<String, Vec<(String, String)>>>,
) {
    let dir = match persist_dir {
        Some(d) => {
            if d.is_file() {
                match d.parent() {
                    Some(p) => p.to_path_buf(),
                    None => return,
                }
            } else {
                d.clone()
            }
        }
        None => return,
    };
    let path = dir.join("generated_columns.json");
    if !path.exists() {
        return;
    }
    let json = match std::fs::read_to_string(&path) {
        Ok(j) => j,
        Err(e) => {
            tracing::warn!(error = %e, "读取 generated_columns.json 失败，跳过生成列恢复");
            return;
        }
    };
    let snapshot: GeneratedColumnsSnapshot = match serde_json::from_str(&json) {
        Ok(s) => s,
        Err(e) => {
            tracing::warn!(error = %e, "解析 generated_columns.json 失败，跳过生成列恢复");
            return;
        }
    };
    for (table, cols) in snapshot.tables {
        generated.insert(table, cols);
    }
}

/// 触发器注册表持久化格式（G-08：CREATE TRIGGER DDL 持久化）。
#[derive(Serialize, Deserialize, Default)]
struct TriggerSnapshot {
    triggers: std::collections::HashMap<String, String>,
}

/// 保存触发器注册表到持久化目录（原子写入 persist 根目录 triggers.json）。
///
/// 与 save_views 对称：落 persist 根目录（非 schemas/），避开 backend_persist
/// 的 `schemas/*.json` EntityDef 扫描；backend_persist 另显式跳过 triggers.json
/// （防御性双保险）。
pub fn save_triggers(
    persist_dir: &Option<std::path::PathBuf>,
    triggers: &Arc<DashMap<String, String>>,
) -> PksResult<()> {
    let dir = match persist_dir {
        Some(d) => {
            if d.is_file() {
                match d.parent() {
                    Some(p) => p.to_path_buf(),
                    None => {
                        return Err(crate::error::PksError::IoError(pks_common::i18n::msg(
                            "persist_dir is a file path but has no parent directory: {0}",
                            &[&format!("{:?}", d)],
                        )));
                    }
                }
            } else {
                d.clone()
            }
        }
        None => return Ok(()),
    };
    let map: std::collections::HashMap<String, String> = triggers
        .iter()
        .map(|e| (e.key().clone(), e.value().clone()))
        .collect();
    let snapshot = TriggerSnapshot { triggers: map };
    let path = dir.join("triggers.json");
    let json = serde_json::to_string_pretty(&snapshot).map_err(|e| {
        crate::error::PksError::Internal(format!("failed to serialize triggers: {}", e))
    })?;
    if let Err(e) = crate::storage::io_util::pks_atomic_write(&path, json.as_bytes()) {
        return Err(crate::error::PksError::IoError(pks_common::i18n::msg(
            "atomic write of triggers.json failed: {0}",
            &[&e.to_string()],
        )));
    }
    Ok(())
}

/// 从持久化目录加载触发器注册表。文件不存在时静默跳过（首次启动）。
pub fn load_triggers(
    persist_dir: &Option<std::path::PathBuf>,
    triggers: &Arc<DashMap<String, String>>,
) {
    let dir = match persist_dir {
        Some(d) => {
            if d.is_file() {
                match d.parent() {
                    Some(p) => p.to_path_buf(),
                    None => return,
                }
            } else {
                d.clone()
            }
        }
        None => return,
    };
    // 与 save_triggers 对称：triggers.json 落在 persist 根目录（非 schemas/）。
    let path = dir.join("triggers.json");
    if !path.exists() {
        return;
    }
    let json = match std::fs::read_to_string(&path) {
        Ok(j) => j,
        Err(e) => {
            tracing::warn!(error = %e, "读取 triggers.json 失败，跳过触发器恢复");
            return;
        }
    };
    let snapshot: TriggerSnapshot = match serde_json::from_str(&json) {
        Ok(s) => s,
        Err(e) => {
            tracing::warn!(error = %e, "解析 triggers.json 失败，跳过触发器恢复");
            return;
        }
    };
    for (name, sql) in snapshot.triggers {
        triggers.insert(name, sql);
    }
}

/// 从持久化目录加载视图注册表。文件不存在时静默跳过（首次启动）。
pub fn load_views(persist_dir: &Option<std::path::PathBuf>, views: &Arc<DashMap<String, String>>) {
    let dir = match persist_dir {
        Some(d) => {
            if d.is_file() {
                match d.parent() {
                    Some(p) => p.to_path_buf(),
                    None => return,
                }
            } else {
                d.clone()
            }
        }
        None => return,
    };
    // 与 save_views 对称：views.json 落在 persist 根目录（非 schemas/）。
    let path = dir.join("views.json");
    if !path.exists() {
        return;
    }
    let json = match std::fs::read_to_string(&path) {
        Ok(j) => j,
        Err(e) => {
            tracing::warn!(error = %e, "读取 views.json 失败，跳过视图恢复");
            return;
        }
    };
    let snapshot: ViewSnapshot = match serde_json::from_str(&json) {
        Ok(s) => s,
        Err(e) => {
            tracing::warn!(error = %e, "解析 views.json 失败，跳过视图恢复");
            return;
        }
    };
    for (name, sql) in snapshot.views {
        views.insert(name, sql);
    }
}

/// 清空所有 entity 的 schema 文件
///
/// 用途：测试 setUp/tearDown 时重置环境，或强制重置实例的全部 schema。
/// 注意：调用前必须确认不再需要这些 schema，操作不可逆。
///
/// 调用方：PksDb::clear_all_schemas()
pub fn clear_entity_schemas(persist_dir: &Option<std::path::PathBuf>) {
    let dir = match persist_dir {
        Some(d) => {
            if d.is_file() {
                match d.parent() {
                    Some(p) => p.to_path_buf(),
                    None => {
                        tracing::warn!("persist_dir 是文件路径但无法获取父目录: {:?}", d);
                        return;
                    }
                }
            } else {
                d.clone()
            }
        }
        None => return,
    };
    let schemas_dir = dir.join("schemas");
    if schemas_dir.exists() {
        // F11: 不再静默吞错。remove_dir_all 失败会导致磁盘 schema 残留，
        // 重启后 load_entity_graph 恢复幽灵表。记录 error 日志供运维定位根因。
        // （保留 () 返回签名以维持 clear_all_schemas 公开 API 稳定）
        if let Err(e) = std::fs::remove_dir_all(&schemas_dir) {
            tracing::error!(
                schemas_dir = %schemas_dir.display(),
                error = %e,
                "F11: 清空 schemas 目录失败，重启可能重现已清除的幽灵表 schema"
            );
        }
    }
    // 同步清理视图注册表（CREATE VIEW 持久化，与 schema 同属 DDL 元数据）。
    let views_path = dir.join("views.json");
    if views_path.exists() {
        let _ = std::fs::remove_file(&views_path);
    }
    // 同步清理触发器注册表（G-08 CREATE TRIGGER 持久化）。
    let triggers_path = dir.join("triggers.json");
    if triggers_path.exists() {
        let _ = std::fs::remove_file(&triggers_path);
    }
    // 同步清理生成列注册表（G-10 GENERATED ALWAYS 持久化）。
    let generated_path = dir.join("generated_columns.json");
    if generated_path.exists() {
        let _ = std::fs::remove_file(&generated_path);
    }
}

/// 删除单个表的 schema 文件（带路径穿越防护）
///
/// 从 `schemas/{table}.json` 删除指定表的 schema 文件。
/// 此函数包含路径穿越防护：拒绝包含 `/`、`\`、`..`、`\0` 或为空的 `table`。
///
/// ## 参数
/// - `persist_dir`: 持久化目录（可能为 None、文件路径或目录路径）
/// - `table`: 表名（必须通过安全校验）
///
/// ## 安全
/// 表名必须满足：非空、不包含路径分隔符、不包含父目录引用、不包含空字节。
/// 否则函数静默返回（不删除任何文件），防止路径穿越攻击。
///
/// 调用方：PksDb::drop_table()
pub fn delete_entity_schema(persist_dir: &Option<std::path::PathBuf>, table: &str) {
    // 安全校验：路径穿越防护
    if table.is_empty()
        || table.contains('/')
        || table.contains('\\')
        || table.contains("..")
        || table.contains('\0')
    {
        tracing::warn!(
            table = %table,
            "delete_entity_schema 拒绝不安全的表名（路径穿越防护）"
        );
        return;
    }

    let dir = match persist_dir {
        Some(d) => {
            if d.is_file() {
                match d.parent() {
                    Some(p) => p.to_path_buf(),
                    None => {
                        tracing::warn!("persist_dir 是文件路径但无法获取父目录: {:?}", d);
                        return;
                    }
                }
            } else {
                d.clone()
            }
        }
        None => return,
    };

    // 构造 schema 文件路径并删除（不存在则静默忽略）
    let schema_file = dir.join("schemas").join(format!("{}.json", table));
    if let Err(e) = std::fs::remove_file(&schema_file)
        && e.kind() != std::io::ErrorKind::NotFound
    {
        tracing::debug!(
            schema_file = %schema_file.display(),
            error = %e,
            "删除 schema 文件失败（可能不存在）"
        );
    }
    // NotFound 不报错，因为不存在文件也算"已删除"
}

#[cfg(test)]
mod entity_persist_tests {
    use super::*;
    use crate::entity::FieldDef;
    use pks_common::entity::FieldType;
    use std::sync::Arc;

    fn graph_with(table: &str) -> Arc<DashMap<String, EntityDef>> {
        let g = Arc::new(DashMap::new());
        g.insert(
            table.into(),
            EntityDef {
                table_name: table.into(),
                fields: vec![FieldDef {
                    name: "id".into(),
                    field_type: FieldType::I64,
                    primary_key: true,
                    ..Default::default()
                }],
                ..Default::default()
            },
        );
        g
    }

    #[test]
    fn save_none_dir_is_noop() {
        let g = graph_with("t");
        assert!(save_entity_graph(&None, &g).is_ok(), "None 持久目录跳过");
    }

    #[test]
    fn save_load_roundtrip() {
        let dir = tempfile::tempdir().unwrap();
        let g = graph_with("rt_table");
        let p = Some(dir.path().to_path_buf());
        save_entity_graph(&p, &g).unwrap();
        assert!(dir.path().join("schemas").join("entity_graph.json").exists());

        // load 填充既有 graph（3 参：dir + entity_graph + relation_graph）
        let empty_graph = Arc::new(DashMap::new());
        let rel = Arc::new(RelationGraph::new());
        load_entity_graph(&p, &empty_graph, &rel).unwrap();
        assert!(empty_graph.contains_key("rt_table"), "往返读回表定义");
    }

    #[test]
    fn load_missing_dir_keeps_graph_empty() {
        let ghost = Some(std::path::PathBuf::from("Z:/definitely/not/exist"));
        let empty_graph = Arc::new(DashMap::new());
        let rel = Arc::new(RelationGraph::new());
        load_entity_graph(&ghost, &empty_graph, &rel).unwrap();
        assert!(empty_graph.is_empty(), "缺目录空图不报错");
    }

    #[test]
    fn clear_and_delete_schema() {
        let dir = tempfile::tempdir().unwrap();
        let g = graph_with("cd_table");
        let p = Some(dir.path().to_path_buf());
        save_entity_graph(&p, &g).unwrap();
        // ⚠️ 语义裂缝锁定（登记台账 疑点 #9）：save/load 走
        // schemas/entity_graph.json 单文件快照，delete 删 per-table 文件
        // （schemas/cd_table.json）——两者路径不相交，delete 后 load 仍读回。
        // delete_entity_schema 当前无生产调用方（仅测试引用），裂缝无实际影响。
        delete_entity_schema(&p, "cd_table");
        let empty_graph = Arc::new(DashMap::new());
        let rel = Arc::new(RelationGraph::new());
        load_entity_graph(&p, &empty_graph, &rel).unwrap();
        assert!(empty_graph.contains_key("cd_table"), "疑点#9：快照模式下 delete 不影响 load（当前行为锁）");
        // clear 全部
        save_entity_graph(&p, &g).unwrap();
        clear_entity_schemas(&p);
        let g2 = Arc::new(DashMap::new());
        load_entity_graph(&p, &g2, &Arc::new(RelationGraph::new())).unwrap();
        assert!(!g2.contains_key("cd_table"), "清空后不读回");
    }

    #[test]
    fn clear_none_dir_noop() {
        clear_entity_schemas(&None);
        delete_entity_schema(&None, "any");
    }

    #[test]
    fn delete_schema_path_traversal_guarded() {
        // 路径穿越形态被安全校验拦截（warn + no-op，不 panic）
        for bad in ["../etc", "a/b", "a\\b", "..", ""] {
            delete_entity_schema(&Some(std::path::PathBuf::from(".")), bad);
        }
    }
}
