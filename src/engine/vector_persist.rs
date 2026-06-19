/// PKS-DB 向量索引持久化辅助模块
///
/// 将向量索引保存到/加载自持久化目录，与 engine 主逻辑解耦。
use std::sync::Arc;

use parking_lot::Mutex as PLMutex;

use crate::error::PksResult;
use crate::executor::DsqpExecutor;

/// 保存所有向量索引到持久化目录
pub fn save_vector_stores(
    persist_dir: &Option<std::path::PathBuf>,
    executor: &DsqpExecutor,
) -> PksResult<()> {
    let dir = match persist_dir {
        Some(d) => d,
        None => return Ok(()),
    };
    let vec_dir = dir.join("vectors");
    match std::fs::create_dir_all(&vec_dir) {
        Ok(()) => {}
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
        Err(e) => {
            return Err(crate::error::PksError::IoError(format!(
                "创建向量目录失败: {}",
                e
            )));
        }
    }

    let stores = match executor.vector_stores().read() {
        Ok(s) => s,
        Err(e) => {
            tracing::warn!("获取向量索引锁失败: {}", e);
            return Ok(());
        }
    };
    for (key, store) in stores.iter() {
        let store = store.lock();
        let file_name = format!("{}.pksv", key.replace("::", "__"));
        let path = vec_dir.join(&file_name);
        if let Err(e) = crate::storage::vector::save_store(&store, &path) {
            tracing::warn!("向量索引 {} 持久化失败: {}", key, e);
        }
    }
    Ok(())
}

/// 从持久化目录加载向量索引
pub fn load_vector_stores(persist_dir: &Option<std::path::PathBuf>, executor: &DsqpExecutor) {
    let dir = match persist_dir {
        Some(d) => d,
        None => return,
    };
    let vec_dir = dir.join("vectors");
    if !vec_dir.exists() {
        return;
    }

    let mut stores = match executor.vector_stores().write() {
        Ok(s) => s,
        Err(_) => return,
    };

    let entries = match std::fs::read_dir(&vec_dir) {
        Ok(e) => e,
        Err(_) => return,
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.extension().is_some_and(|e| e == "pksv") {
            if let Ok(store) = crate::storage::vector::load_store(&path) {
                let key = path
                    .file_stem()
                    .and_then(|s| s.to_str())
                    .unwrap_or("")
                    .replace("__", "::");
                let store = Arc::new(PLMutex::new(store));
                stores.insert(key, store);
            }
        }
    }
}
