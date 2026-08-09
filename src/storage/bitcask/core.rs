/// BitcaskCore — Bitcask 引擎的 StorageCore 适配器
///
/// 将 BitcaskBackend 的表级接口适配为 StorageCore 的字节级 KV 接口。
///
/// 映射规则：
/// - 使用固定表 "__pipeline_core__" 作为 KV 命名空间
/// - key 直接使用传入的字节（不限制 i64）
///
/// 设计决策：
/// - 通过 BitcaskBackend 的 engine 字段直接操作底层 KV
/// - 保持 SecureRecord 封装/解封逻辑
use crate::error::PksResult;
use crate::storage::bitcask_backend::BitcaskBackend;
use crate::storage::core::StorageCore;
use crate::storage::pks_backend::StorageBackend;
use std::sync::Arc;

/// 默认 KV 命名空间表名
const DEFAULT_KV_TABLE: &str = "__pipeline_core__";

/// BitcaskCore — Bitcask 的 StorageCore 实现
pub struct BitcaskCore {
    backend: BitcaskBackend,
}

impl BitcaskCore {
    /// 从现有 BitcaskBackend 创建
    pub fn from_backend(backend: BitcaskBackend) -> Self {
        Self { backend }
    }

    /// 创建内存实例
    pub fn open_memory() -> PksResult<Self> {
        let backend = BitcaskBackend::open_memory()?;
        let core = Self { backend };
        core.ensure_kv_table();
        Ok(core)
    }

    /// 确保 KV 命名空间表存在
    fn ensure_kv_table(&self) {
        if let Err(e) = self.backend.ensure_namespace(DEFAULT_KV_TABLE) {
            tracing::error!("KV 命名空间表初始化失败: {:?}", e);
        }
    }

    /// 获取底层 Backend 引用
    pub fn backend(&self) -> &BitcaskBackend {
        &self.backend
    }
}

impl StorageCore for BitcaskCore {
    fn get_raw(&self, key: &[u8]) -> PksResult<Option<Vec<u8>>> {
        let sealed = self
            .backend
            .engine
            .get(DEFAULT_KV_TABLE, key)
            .map_err(|e| crate::error::PksError::StorageError(e.to_string()))?;
        match sealed {
            Some(data) => {
                let plain = self.backend.open_value_bytes(&data)?;
                Ok(Some(plain))
            }
            None => Ok(None),
        }
    }

    fn put_raw(&self, key: &[u8], value: &[u8]) -> PksResult<()> {
        self.ensure_kv_table();
        let sealed = self.backend.seal_value_bytes(value)?;
        self.backend
            .engine
            .insert(DEFAULT_KV_TABLE, key, &sealed)
            .map_err(|e| crate::error::PksError::StorageError(e.to_string()))?;
        Ok(())
    }

    fn delete_raw(&self, key: &[u8]) -> PksResult<()> {
        self.backend
            .engine
            .remove(DEFAULT_KV_TABLE, key)
            .map_err(|e| crate::error::PksError::StorageError(e.to_string()))?;
        Ok(())
    }

    fn exists_raw(&self, key: &[u8]) -> PksResult<bool> {
        Ok(self
            .backend
            .engine
            .get(DEFAULT_KV_TABLE, key)
            .map_err(|e| crate::error::PksError::StorageError(e.to_string()))?
            .is_some())
    }

    fn flush(&self) -> PksResult<()> {
        self.backend.flush()
    }

    fn engine_name(&self) -> &str {
        "bitcask_core"
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_bitcask_core_roundtrip() {
        let core = BitcaskCore::open_memory().expect("创建 BitcaskCore 失败");
        core.put_raw(b"key1", b"value1").unwrap();
        let v = core.get_raw(b"key1").unwrap();
        assert_eq!(v, Some(b"value1".to_vec()));
    }
}
