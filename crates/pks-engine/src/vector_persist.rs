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
            return Err(crate::error::PksError::IoError(
                pks_common::i18n::msg("failed to create vectors directory: {0}", &[&e.to_string()]),
            ));
        }
    }

    let stores = match executor.vector_stores().read() {
        Ok(s) => s,
        Err(e) => {
            tracing::warn!(error = %e, "vector store lock acquisition failed");
            return Ok(());
        }
    };
    for (key, store) in stores.iter() {
        let store = store.lock();
        let file_name = format!("{}.pksv", key.replace("::", "__"));
        // BugHunt 修复（CWE-22 写入穿越）：key 仅替换 "::"，未滤 / \ .. \0，
        // `dir/vectors/{file_name}` 可穿越到父目录写任意 .pksv（恶意 key 源于未校验的表/字段名）。
        // 含路径字符的 key 跳过持久化（合法 key 形如 "table__field"，无路径字符，不受影响）。
        if file_name.contains('/')
            || file_name.contains('\\')
            || file_name.contains("..")
            || file_name.contains('\0')
        {
            tracing::warn!(key = %key, "suspicious vector store key skipped (path chars, traversal guard)");
            continue;
        }
        let path = vec_dir.join(&file_name);
        if let Err(e) = crate::storage::vector::save_store(&store, &path) {
            tracing::warn!(key = %key, error = %e, "vector index persist failed");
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

    // F9: 锁中毒此前静默 return，运维无法感知向量索引加载被跳过。
    // 记录 error 后返回（加载失败不阻塞启动，但必须可观测）。
    let mut stores = match executor.vector_stores().write() {
        Ok(s) => s,
        Err(e) => {
            tracing::error!(error = %e, "F9: vector_stores write lock poisoned, vector index load skipped");
            return;
        }
    };

    let entries = match std::fs::read_dir(&vec_dir) {
        Ok(e) => e,
        Err(e) => {
            tracing::error!(
                vec_dir = %vec_dir.display(),
                error = %e,
                "F9: vector dir read failed, vector indexes will not be restored"
            );
            return;
        }
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.extension().is_some_and(|e| e == "pksv") {
            match crate::storage::vector::load_store(&path) {
                Ok(store) => {
                    let key = path
                        .file_stem()
                        .and_then(|s| s.to_str())
                        .unwrap_or("")
                        .replace("__", "::");
                    let store = Arc::new(PLMutex::new(store));
                    stores.insert(key, store);
                }
                // F9: 单个向量文件加载失败此前静默跳过，损坏/不兼容文件被无感丢弃。
                Err(e) => {
                    tracing::warn!(
                        path = %path.display(),
                        error = %e,
                        "F9: vector index file load failed, skipped (corrupt or incompatible version?)"
                    );
                }
            }
        }
    }
}

// ────────────────── 覆盖测试 ──────────────────

#[cfg(test)]
mod vector_persist_tests {
    use super::*;
    use crate::executor::DsqpExecutor;
    use crate::storage::bitcask_backend::BitcaskBackend;
    use pks_common::storage_backend::StorageBackend;
    use std::sync::Arc;

    fn make_executor() -> DsqpExecutor {
        let storage: Arc<dyn StorageBackend> = Arc::new(BitcaskBackend::open_memory().unwrap());
        DsqpExecutor::new(storage)
    }

    /// persist_dir=None → 早退 Ok（零 IO）
    #[test]
    fn none_dir_noop() {
        let exec = make_executor();
        assert!(save_vector_stores(&None, &exec).is_ok());
    }

    /// 空存储 + 有目录：目录创建成功且 Ok
    #[test]
    fn empty_stores_saves_ok() {
        let exec = make_executor();
        let tmp = tempfile::TempDir::new().unwrap();
        assert!(save_vector_stores(&Some(tmp.path().to_path_buf()), &exec).is_ok());
    }
}
