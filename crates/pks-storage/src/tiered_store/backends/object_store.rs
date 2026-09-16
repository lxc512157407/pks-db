//! ObjectStoreBlockPersistence — 冷层块落到对象存储（S3/OSS/MinIO/Azure/GCS）
//!
//! 用 [object_store](https://docs.rs/object_store) crate 统一适配多家云协议。
//! 每个 WarmBlock 存为一个 object，key = `{prefix}/{table}/{block_idx}.blk`，
//! 内容 = postcard 序列化的 WarmBlock bytes。
//!
//! ## 异步桥接
//!
//! `object_store` 是 async API，而 `BlockPersistence` trait 是 sync（冷区 evict
//! 不在决定写吞吐的主路径上——见对话决策）。本后端内部持有一个专用 tokio runtime，
//! 用 `block_on` 把 async 调用桥到 sync 接口。runtime 单独建，避免与上层 runtime 嵌套。
//!
//! ## handle 语义
//!
//! handle = object key 的 bytes（`{prefix}/{table}/{block_idx}.blk`），opaque to caller。
//!
//! ## 测试
//!
//! 用 `object_store::memory::InMemoryStore`（crate 自带，无需 minio/s3 环境）验证
//! round-trip + object key 布局，零外部依赖。

use std::sync::Arc;

use object_store::{ObjectStore, local::LocalFileSystem, memory::InMemory};
use parking_lot::Mutex;
use postcard::{from_bytes, to_allocvec};
use tokio::runtime::Runtime;

use pks_common::storage_config::ObjectStoreConfig;
use crate::tiered_store::{BlockHandle, BlockPersistence, WarmBlock};

/// 表名安全化：仅 [A-Za-z0-9_]，防 object key 注入 / 路径越界。
fn sanitize_table(table: &str) -> String {
    table
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '_' {
                c
            } else {
                '_'
            }
        })
        .collect()
}

/// 进程级专用 block_on runtime（plan41 §11.49 修复：原为每实例 `rt: Runtime` 字段，
/// 在 async 上下文（如 MCP handler）中构造的后端 drop 时触发 tokio panic
/// "Cannot drop a runtime in a context where blocking is not allowed"——
/// `/api/backup` target=memory 路径每次调用必炸。改为全局 OnceLock 单例：
/// 永不 drop（进程生命周期），多后端实例共享同一桥接 runtime，无嵌套。
fn bridge_rt() -> &'static Runtime {
    static RT: std::sync::OnceLock<Runtime> = std::sync::OnceLock::new();
    RT.get_or_init(|| Runtime::new().expect("bridge runtime start"))
}

/// 对象存储冷层后端。
///
/// BATCH6-🟡-3.5 审计（确认，低风险）：ObjectStoreBlockPersistence 持有专用 tokio
/// Runtime，用 block_on 桥接 async→sync。若 async 块内发生 panic（如 postcard
/// 反序列化失败 unwrap），Runtime 被 poison，后续 block_on 调用直接 panic。
/// 当前 async 块内无 unwrap/panic 路径，风险可控；若需防御，可用 `catch_unwind`
/// 包裹 async 块并转 Err。
pub struct ObjectStoreBlockPersistence {
    store: Arc<dyn ObjectStore>,
    /// object key 前缀
    prefix: String,
    /// (table, block_idx) → object key，避免重复拼接 + 快速删除
    index: Mutex<std::collections::HashMap<(String, usize), String>>,
}

impl ObjectStoreBlockPersistence {
    /// 用已构造的 ObjectStore + 前缀构造（注入测试用 InMemoryStore）。
    pub fn with_store(store: Arc<dyn ObjectStore>, prefix: impl Into<String>) -> Result<Self, String> {
        Ok(Self {
            store,
            prefix: prefix.into(),
            index: Mutex::new(std::collections::HashMap::new()),
        })
    }

    /// 内存对象存储（测试用，零外部依赖）。
    pub fn in_memory(prefix: impl Into<String>) -> Result<Self, String> {
        Self::with_store(Arc::new(InMemory::new()), prefix)
    }

    /// 从 `[storage.object_store]` 配置构造。
    ///
    /// - `backend = "memory"` → InMemory（测试）
    /// - `backend = "local"` → LocalFileSystem（本地文件作 mock，prefix = endpoint）
    /// - `backend = "s3"` → AmazonS3（需 endpoint/bucket/region/key）
    pub fn from_config(cfg: &ObjectStoreConfig) -> Result<Self, String> {
        let prefix = cfg.prefix.clone();
        let store: Arc<dyn ObjectStore> = match cfg.backend.as_str() {
            "memory" | "" => Arc::new(InMemory::new()),
            "local" => {
                // endpoint 当作本地目录前缀
                Arc::new(
                    LocalFileSystem::new_with_prefix(&cfg.endpoint)
                        .map_err(|e| format!("local object store: {e}"))?,
                )
            }
            #[cfg(feature = "object-store")]
            "s3" => {
                use object_store::aws::AmazonS3Builder;
                let mut b = AmazonS3Builder::new().with_bucket_name(&cfg.bucket);
                b = b.with_region(if cfg.region.is_empty() {
                    "us-east-1".to_string()
                } else {
                    cfg.region.clone()
                });
                if !cfg.endpoint.is_empty() {
                    b = b.with_endpoint(&cfg.endpoint);
                }
                if cfg.allow_http {
                    b = b.with_allow_http(true);
                }
                if !cfg.access_key_id.is_empty() {
                    b = b.with_access_key_id(&cfg.access_key_id);
                }
                if !cfg.secret_access_key.is_empty() {
                    b = b.with_secret_access_key(&cfg.secret_access_key);
                }
                Arc::new(b.build().map_err(|e| format!("s3 builder: {e}"))?)
            }
            other => {
                return Err(format!(
                    "unknown object_store backend: {other} (supported: memory/local/s3)"
                ));
            }
        };
        Ok(Self::with_store(store, prefix)?)
    }

    fn object_key(&self, table: &str, block_idx: usize) -> String {
        format!("{}/{}/{block_idx}.blk", self.prefix, sanitize_table(table))
    }
}

impl BlockPersistence for ObjectStoreBlockPersistence {
    fn write_block(
        &self,
        table: &str,
        block_idx: usize,
        warm_block: &WarmBlock,
    ) -> Result<BlockHandle, String> {
        let key = self.object_key(table, block_idx);
        let bytes = to_allocvec(warm_block).map_err(|e| format!("serialize: {e}"))?;
        let path: object_store::path::Path = key.as_str().into();
        let store = Arc::clone(&self.store);
        let payload = object_store::PutPayload::from_bytes(bytes::Bytes::from(bytes));
        bridge_rt()
            .block_on(async move { store.put(&path, payload).await })
            .map_err(|e| format!("object_store put {key}: {e}"))?;

        self.index
            .lock()
            .insert((table.to_string(), block_idx), key.clone());
        Ok(key.into_bytes())
    }

    fn read_block(
        &self,
        table: &str,
        block_idx: usize,
        handle: &BlockHandle,
    ) -> Result<Option<WarmBlock>, String> {
        let key = if let Some(k) = self.index.lock().get(&(table.to_string(), block_idx)) {
            k.clone()
        } else {
            std::str::from_utf8(handle)
                .map_err(|e| format!("handle utf8: {e}"))?
                .to_string()
        };
        let path: object_store::path::Path = key.as_str().into();
        let store = Arc::clone(&self.store);
        let bytes = bridge_rt()
            .block_on(async move {
                use object_store::GetResult;
                match store.get(&path).await {
                    Ok(resp) => resp
                        .bytes()
                        .await
                        .map(|b| Some(b))
                        .map_err(|e| format!("get bytes: {e}")),
                    Err(object_store::Error::NotFound { .. }) => Ok(None),
                    Err(e) => Err(format!("object_store get: {e}")),
                }
            })
            .map_err(|e| e)?;
        let bytes = match bytes {
            Some(b) => b,
            None => return Ok(None),
        };
        match from_bytes::<WarmBlock>(&bytes) {
            Ok(mut block) => {
                block.last_access = Some(std::time::Instant::now());
                Ok(Some(block))
            }
            Err(e) => Err(format!("deserialize: {e}")),
        }
    }

    fn delete_block(
        &self,
        table: &str,
        block_idx: usize,
        _handle: &BlockHandle,
    ) -> Result<(), String> {
        let key = self.index.lock().remove(&(table.to_string(), block_idx));
        if let Some(k) = key {
            let path: object_store::path::Path = k.as_str().into();
            let store = Arc::clone(&self.store);
            bridge_rt()
                .block_on(async move { store.delete(&path).await })
                .map_err(|e| format!("object_store delete: {e}"))?;
        }
        Ok(())
    }

    fn list_blocks(&self, table: &str) -> Result<Vec<(usize, BlockHandle)>, String> {
        let index = self.index.lock();
        let mut result = Vec::new();
        for ((t, idx), key) in index.iter() {
            if *t == table {
                result.push((*idx, key.clone().into_bytes()));
            }
        }
        Ok(result)
    }
}

impl ObjectStoreBlockPersistence {
    /// 便捷构造：返回 Arc<dyn BlockPersistence>，供 builder 注入。
    pub fn into_arc(self) -> Arc<dyn BlockPersistence + Send + Sync> {
        Arc::new(self)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_block(idx: usize) -> WarmBlock {
        WarmBlock {
            block_idx: idx,
            compressed_columns: vec![],
            raw_columns: vec![],
            keys: vec![100 * idx as i64, 100 * idx as i64 + 1],
            deleted: vec![false, true],
            row_count: 2,
            original_size: 512,
            compressed_size: 128,
            last_access: Some(std::time::Instant::now()),
        }
    }

    #[test]
    fn object_store_roundtrip_in_memory() {
        let p = ObjectStoreBlockPersistence::in_memory("pks/cold").unwrap();

        let block = sample_block(7);
        let handle = p.write_block("events", 7, &block).unwrap();
        let loaded = p.read_block("events", 7, &handle).unwrap().unwrap();
        assert_eq!(loaded.block_idx, 7);
        assert_eq!(loaded.keys, vec![700, 701]);

        // object key 布局正确：prefix/table/idx.blk
        assert_eq!(
            std::str::from_utf8(&handle).unwrap(),
            "pks/cold/events/7.blk"
        );

        // 删除后读不到
        let empty: Vec<u8> = Vec::new();
        p.delete_block("events", 7, &empty).unwrap();
        assert!(p.read_block("events", 7, &handle).unwrap().is_none());
    }

    #[test]
    fn object_store_table_isolation() {
        let p = ObjectStoreBlockPersistence::in_memory("cold").unwrap();
        let block = sample_block(3);

        let h_a = p.write_block("orders", 3, &block).unwrap();
        // 用 table_b 的 handle 读 → 不同的 object key，读不到 table_a 的块
        let h_b = p.object_key("returns", 3).into_bytes();
        assert!(p.read_block("returns", 3, &h_b).unwrap().is_none());
        // table_a 正常读
        assert_eq!(
            p.read_block("orders", 3, &h_a).unwrap().unwrap().block_idx,
            3
        );
    }

    #[test]
    fn object_store_read_missing() {
        let p = ObjectStoreBlockPersistence::in_memory("cold").unwrap();
        let empty: Vec<u8> = Vec::new();
        assert!(p.read_block("nope", 999, &empty).unwrap().is_none());
    }
}
