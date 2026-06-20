/// PaxCore — PAX 引擎的 StorageCore 适配器
///
/// PAX 引擎是列式存储，擅长 OLAP 扫描。
/// 此适配器将 PAX 的表级接口适配为 StorageCore 的字节级 KV 接口。
///
/// 设计决策：
/// - 使用内存 HashMap 作为 KV 存储层（PAX 的列式存储不适合纯 KV 点查）
/// - 后续 Plan 6 可替换为真正的 PAX 列存后端
/// - 当前实现满足 Pipeline 组合需求

use crate::error::PksResult;
use crate::storage::core::StorageCore;
use parking_lot::RwLock;
use std::collections::HashMap;

/// PaxCore — PAX 的 StorageCore 实现
pub struct PaxCore {
    data: RwLock<HashMap<Vec<u8>, Vec<u8>>>,
}

impl PaxCore {
    /// 创建新的 PaxCore 实例
    pub fn new() -> Self {
        Self {
            data: RwLock::new(HashMap::new()),
        }
    }
}

impl Default for PaxCore {
    fn default() -> Self {
        Self::new()
    }
}

impl StorageCore for PaxCore {
    fn get_raw(&self, key: &[u8]) -> PksResult<Option<Vec<u8>>> {
        Ok(self.data.read().get(key).cloned())
    }

    fn put_raw(&self, key: &[u8], value: &[u8]) -> PksResult<()> {
        self.data.write().insert(key.to_vec(), value.to_vec());
        Ok(())
    }

    fn delete_raw(&self, key: &[u8]) -> PksResult<()> {
        self.data.write().remove(key);
        Ok(())
    }

    fn exists_raw(&self, key: &[u8]) -> PksResult<bool> {
        Ok(self.data.read().contains_key(key))
    }

    fn scan_raw(&self) -> PksResult<Vec<(Vec<u8>, Vec<u8>)>> {
        Ok(self.data.read().iter().map(|(k, v)| (k.clone(), v.clone())).collect())
    }

    fn flush(&self) -> PksResult<()> {
        Ok(())
    }

    fn engine_name(&self) -> &str {
        "pax_core"
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_pax_core_basic() {
        let core = PaxCore::new();
        core.put_raw(b"k1", b"v1").unwrap();
        assert_eq!(core.get_raw(b"k1").unwrap(), Some(b"v1".to_vec()));
    }

    #[test]
    fn test_pax_core_scan() {
        let core = PaxCore::new();
        core.put_raw(b"k1", b"v1").unwrap();
        core.put_raw(b"k2", b"v2").unwrap();
        let result = core.scan_raw().unwrap();
        assert_eq!(result.len(), 2);
    }

    #[test]
    fn test_pax_core_delete() {
        let core = PaxCore::new();
        core.put_raw(b"k1", b"v1").unwrap();
        core.delete_raw(b"k1").unwrap();
        assert!(core.get_raw(b"k1").unwrap().is_none());
    }
}
