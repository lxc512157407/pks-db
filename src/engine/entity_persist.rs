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
                    None => return Ok(()),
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
            return Err(crate::error::PksError::IoError(format!(
                "创建 schemas 目录失败: {}",
                e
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
        crate::error::PksError::Internal(format!("序列化 entity_graph 失败: {}", e))
    })?;
    std::fs::write(&path, json).map_err(|e| {
        crate::error::PksError::IoError(format!("写入 entity_graph.json 失败: {}", e))
    })?;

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
                    None => return Ok(()),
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
        crate::error::PksError::IoError(format!("读取 entity_graph.json 失败: {}", e))
    })?;
    let snapshot: EntityGraphSnapshot = serde_json::from_str(&json).map_err(|e| {
        crate::error::PksError::Internal(format!("反序列化 entity_graph 失败: {}", e))
    })?;

    // 恢复到 entity_graph
    for entity in snapshot.entities {
        entity_graph.insert(entity.table_name.clone(), entity.clone());
        // 恢复 relation_graph
        relation_graph.load_entity(&entity);
    }

    Ok(())
}

/// 删除单个 entity 的 schema 文件
pub fn delete_entity_schema(persist_dir: &Option<std::path::PathBuf>, table: &str) {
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
    let schema_path = dir.join("schemas").join(format!("{}.json", table));
    let _ = std::fs::remove_file(&schema_path);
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
                    None => return,
                }
            } else {
                d.clone()
            }
        }
        None => return,
    };
    let schemas_dir = dir.join("schemas");
    if schemas_dir.exists() {
        let _ = std::fs::remove_dir_all(&schemas_dir);
    }
}
