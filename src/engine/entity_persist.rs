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
                        return Err(crate::error::PksError::IoError(format!(
                            "persist_dir 是文件路径但无法获取父目录: {:?}",
                            d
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

    // F3: 原子写入 — 先写临时文件再 rename，避免写入中途崩溃导致 entity_graph.json
    // 半写损坏（重启 load_entity_graph 解析失败 → 全部 schema 丢失）。
    // 复用 executor/backup_ops.rs 的 tmp+rename 范式：临时文件必须与目标在同一目录
    // （同一文件系统）才能保证 rename 的原子性。
    let tmp_path = schema_dir.join("entity_graph.json.tmp");
    if let Err(e) = std::fs::write(&tmp_path, &json) {
        return Err(crate::error::PksError::IoError(format!(
            "写入 entity_graph.json.tmp 失败: {}",
            e
        )));
    }
    if let Err(e) = std::fs::rename(&tmp_path, &path) {
        let _ = std::fs::remove_file(&tmp_path);
        return Err(crate::error::PksError::IoError(format!(
            "原子替换 entity_graph.json 失败: {}",
            e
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
                        return Err(crate::error::PksError::IoError(format!(
                            "persist_dir 是文件路径但无法获取父目录: {:?}",
                            d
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
    if let Err(e) = std::fs::remove_file(&schema_file) {
        if e.kind() != std::io::ErrorKind::NotFound {
            tracing::debug!(
                schema_file = %schema_file.display(),
                error = %e,
                "删除 schema 文件失败（可能不存在）"
            );
        }
        // NotFound 不报错，因为不存在文件也算"已删除"
    }
}
