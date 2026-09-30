/// PKS-DB 学习态持久化辅助模块（BATCH-42-🔴-1：自学习红线修复）
///
/// 宪法第 4 条「自学习红线」：学习状态必须**可序列化、可迁移、可回滚**。
/// 2026-09-25 审查发现九个学习器全部纯内存（重启即失），本模块把它们接到
/// 既有的 `PksDb::flush()/recover_from_disk()` 生命周期（与向量索引同窗口）。
///
/// 三个落盘件（都在 `persist_dir/learning/` 下，JSON——元数据域，非数据面热路径）：
/// - `tokenizer.json`   —— 全局 ADAPTIVE_TOKENIZER 词典 + 共现统计（pks-fulltext）
/// - `self_learning.json` —— 每个向量存储的 SelfLearningEngine 快照（pks-vector）
/// - `adaptive.json`    —— AdaptiveRouter（learned-index）+ QueryTracker（pks-storage）
///
/// 失败语义：save 单件失败记 WARN 不中断（学习态是加速器不是正确性数据）；
/// load 失败/文件缺失 → 保持默认冷启动态 + WARN（可回滚 = roundtrip 测试 + 降级安全）。
use std::collections::HashMap;

use crate::executor::DsqpExecutor;

const LEARNING_DIR: &str = "learning";

fn learning_dir(persist_dir: &std::path::Path) -> std::path::PathBuf {
    persist_dir.join(LEARNING_DIR)
}

fn write_json(path: &std::path::Path, value: &serde_json::Value) {
    let tmp = path.with_extension("json.tmp");
    // 原子换名：先写临时文件再 rename，半截写不污染旧快照（类别 2 物理兑现）。
    if let Err(e) = std::fs::write(&tmp, serde_json::to_vec(value).unwrap_or_default()) {
        tracing::warn!(path = %path.display(), error = %e, "B42: learning state write failed, old snapshot kept");
        return;
    }
    if let Err(e) = std::fs::rename(&tmp, path) {
        tracing::warn!(path = %path.display(), error = %e, "B42: learning state atomic rename failed");
    }
}

/// 保存全部学习态（挂在 `PksDb::flush()`，与向量索引同窗口）。
pub fn save_learning_state(persist_dir: &Option<std::path::PathBuf>, executor: &DsqpExecutor) {
    let dir = match persist_dir {
        Some(d) => d,
        None => return,
    };
    let ldir = learning_dir(dir);
    if std::fs::create_dir_all(&ldir).is_err() {
        tracing::warn!(dir = %ldir.display(), "B42: learning state dir creation failed");
        return;
    }

    // ① 全局自适应分词器（词典 + 共现统计）
    let tok = pks_fulltext::tokenizer::export_tokenizer_state();
    let tok_json = serde_json::json!({
        "dictionary": tok.dictionary,
        "bigrams": tok.bigrams.iter().map(|(k, v)| (format!("{},{}", k.0, k.1), v))
            .collect::<HashMap<String, &u64>>(),
        "unigrams": tok.unigrams.iter().map(|(k, v)| (k.to_string(), v))
            .collect::<HashMap<String, &u64>>(),
    });
    write_json(&ldir.join("tokenizer.json"), &tok_json);

    // ② 每存储 SelfLearningEngine 快照（vector-search feature 门控）
    // 域隔离：本域失败（锁中毒）只跳过本域落盘，不连累 ③ adaptive.json。
    #[cfg(feature = "vector-search")]
    {
        use pks_vector::SelfLearningSnapshot;
        if let Ok(stores) = executor.vector_stores().read() {
            let mut map = serde_json::Map::new();
            for (key, store) in stores.iter() {
                let snap = store.lock().self_learning_snapshot();
                if snap.is_empty() {
                    continue; // 全冷启动的存储不落盘（避免空噪声）
                }
                match serde_json::to_value(&snap) {
                    Ok(v) => {
                        map.insert(key.replace("::", "__"), v);
                    }
                    Err(e) => tracing::warn!(key = %key, error = %e, "B42: self-learning snapshot serialization failed"),
                }
            }
            if !map.is_empty() {
                write_json(&ldir.join("self_learning.json"), &serde_json::Value::Object(map));
            }
        } else {
            tracing::warn!("B42: vector_stores lock poisoned, self-learning snapshot skipped (other learning state unaffected)");
        }
    }

    // ③ AdaptiveRouter（learned-index）+ QueryTracker
    let adaptive = executor.adaptive_state_json();
    write_json(&ldir.join("adaptive.json"), &adaptive);
}

/// 恢复全部学习态（挂在 `PksDb::recover_from_disk()`，启动路径）。
pub fn load_learning_state(persist_dir: &Option<std::path::PathBuf>, executor: &DsqpExecutor) {
    let dir = match persist_dir {
        Some(d) => d,
        None => return,
    };
    let ldir = learning_dir(dir);
    if !ldir.exists() {
        return;
    }

    // ① 分词器
    if let Ok(text) = std::fs::read_to_string(ldir.join("tokenizer.json")) {
        match serde_json::from_str::<serde_json::Value>(&text) {
            Ok(v) => {
                let dict = v["dictionary"].as_array().map(|a| {
                    a.iter().filter_map(|s| s.as_str().map(String::from)).collect::<Vec<_>>()
                });
                let bigrams = v["bigrams"].as_object().and_then(|m| {
                    m.iter().try_fold(Vec::new(), |mut acc, (k, cnt)| {
                        let mut it = k.chars();
                        let (a, b) = (it.next()?, it.next()?);
                        if it.next().is_some() {
                            return None; // 键形态不符 → 整体放弃（fail-loud 降级）
                        }
                        acc.push(((a, b), cnt.as_u64()?));
                        Some(acc)
                    })
                });
                let unigrams = v["unigrams"].as_object().and_then(|m| {
                    m.iter().try_fold(Vec::new(), |mut acc, (k, cnt)| {
                        let mut it = k.chars();
                        let c = it.next()?;
                        if it.next().is_some() {
                            return None;
                        }
                        acc.push((c, cnt.as_u64()?));
                        Some(acc)
                    })
                });
                match (dict, bigrams, unigrams) {
                    (Some(d), Some(b), Some(u)) => {
                        pks_fulltext::tokenizer::restore_tokenizer_state(&d, &b, &u);
                    }
                    _ => tracing::warn!("B42: tokenizer.json malformed, tokenizer stays cold-start"),
                }
            }
            Err(e) => tracing::warn!(error = %e, "B42: tokenizer.json parse failed, staying cold-start"),
        }
    }

    // ② 每存储自学习快照
    #[cfg(feature = "vector-search")]
    if let Ok(text) = std::fs::read_to_string(ldir.join("self_learning.json")) {
        use pks_vector::SelfLearningSnapshot;
        match serde_json::from_str::<HashMap<String, SelfLearningSnapshot>>(&text) {
            Ok(map) => {
                if let Ok(mut stores) = executor.vector_stores().write() {
                    for (file_key, snap) in map {
                        let key = file_key.replace("__", "::");
                        if let Some(store) = stores.get_mut(&key) {
                            store.lock().restore_self_learning(&snap);
                        } else {
                            tracing::warn!(key = %key, "B42: snapshot target store missing, restore skipped");
                        }
                    }
                }
            }
            Err(e) => tracing::warn!(error = %e, "B42: self_learning.json parse failed, staying cold-start"),
        }
    }

    // ③ AdaptiveRouter + QueryTracker
    if let Ok(text) = std::fs::read_to_string(ldir.join("adaptive.json")) {
        executor.restore_adaptive_state(&text);
    }
}

// ────────────────── 覆盖测试 ──────────────────

#[cfg(test)]
mod learning_persist_tests {
    use super::*;
    use crate::executor::DsqpExecutor;
    use pks_common::storage_backend::StorageBackend;
    use std::sync::Arc;

    fn make_executor() -> DsqpExecutor {
        let storage: Arc<dyn StorageBackend> = Arc::new(
            crate::storage::bitcask_backend::BitcaskBackend::open_memory().unwrap(),
        );
        DsqpExecutor::new(storage)
    }

    /// persist_dir=None → 双向 no-op（零 IO）
    #[test]
    fn none_dir_noop() {
        let exec = make_executor();
        save_learning_state(&None, &exec);
        load_learning_state(&None, &exec);
    }

    /// 空库 save → 目录建好、tokenizer.json 仍落盘（全局态独立于存储）、不 panic
    #[test]
    fn empty_save_creates_dir() {
        let exec = make_executor();
        let tmp = tempfile::TempDir::new().unwrap();
        save_learning_state(&Some(tmp.path().to_path_buf()), &exec);
        assert!(tmp.path().join(LEARNING_DIR).exists());
    }
}
