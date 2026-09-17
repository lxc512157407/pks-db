//! PaxCore — PAX 引擎的 StorageCore 适配器
//!
//! PAX 引擎是列式存储，擅长 OLAP 扫描。
//! 此适配器将 PAX 的表级接口适配为 StorageCore 的字节级 KV 接口。
//!
//! 设计决策：
//! - 使用内存 HashMap 作为 KV 存储层（PAX 的列式存储不适合纯 KV 点查）
//! - 后续 Plan 6 可替换为真正的 PAX 列存后端
//! - 当前实现满足 Pipeline 组合需求

use pks_common::error::PksResult;
use pks_bitcask::core::StorageCore;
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

    fn flush(&self) -> PksResult<()> {
        Ok(())
    }

    fn engine_name(&self) -> &str {
        "pax_core"
    }
}

// 以下方法不属于 StorageCore trait，仅 PaxCore 内部/测试使用
impl PaxCore {
    /// 扫描所有 key-value（PaxCore 专用，非 trait 方法）
    pub fn scan_raw(&self) -> PksResult<Vec<(Vec<u8>, Vec<u8>)>> {
        Ok(self
            .data
            .read()
            .iter()
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect())
    }
}


// ────────────────── 覆盖测试 ──────────────────

#[cfg(test)]
mod pax_core_tests {
    use super::*;

    /// put/get 往返
    #[test]
    fn put_get_roundtrip() {
        let core = PaxCore::new();
        core.put_raw(b"k1", b"v1").unwrap();
        assert_eq!(core.get_raw(b"k1").unwrap(), Some(b"v1".to_vec()));
    }

    /// get 未命中 → None
    #[test]
    fn get_missing_none() {
        let core = PaxCore::new();
        assert_eq!(core.get_raw(b"ghost").unwrap(), None);
    }

    /// delete 移除
    #[test]
    fn delete_removes() {
        let core = PaxCore::new();
        core.put_raw(b"k", b"v").unwrap();
        core.delete_raw(b"k").unwrap();
        assert_eq!(core.get_raw(b"k").unwrap(), None);
    }

    /// delete 不存在键 → Ok（幂等）
    #[test]
    fn delete_missing_ok() {
        let core = PaxCore::new();
        core.delete_raw(b"ghost").unwrap();
    }

    /// scan_raw 全量列举 + update 语义（同 key 覆盖）
    #[test]
    fn scan_and_overwrite() {
        let core = PaxCore::new();
        core.put_raw(b"a", b"1").unwrap();
        core.put_raw(b"b", b"2").unwrap();
        core.put_raw(b"a", b"9").unwrap();
        let all = core.scan_raw().unwrap();
        assert_eq!(all.len(), 2, "同 key 覆盖不重复");
        let a_pair = all.iter().find(|(k, _)| k == b"a").unwrap();
        assert_eq!(a_pair.1, b"9");
    }
}
