//! ALT-Index 管理器（全局）
//!
//! 管理多个命名索引实例。

use std::collections::HashMap;

use super::index::{AltIndex, AltIndexConfig};

/// 全局 ALT-Index 管理器
pub struct AltIndexManager {
    indexes: HashMap<String, AltIndex>,
}

impl Default for AltIndexManager {
    fn default() -> Self {
        Self::new()
    }
}

impl AltIndexManager {
    /// 创建空的管理器
    pub fn new() -> Self {
        AltIndexManager {
            indexes: HashMap::new(),
        }
    }

    /// 获取或创建索引
    pub fn get_or_create(&mut self, name: &str, config: AltIndexConfig) -> &mut AltIndex {
        self.indexes
            .entry(name.to_string())
            .or_insert_with(|| AltIndex::new(config))
    }

    /// 获取索引
    pub fn get(&self, name: &str) -> Option<&AltIndex> {
        self.indexes.get(name)
    }

    /// 获取索引（可变）
    pub fn get_mut(&mut self, name: &str) -> Option<&mut AltIndex> {
        self.indexes.get_mut(name)
    }

    /// 列出所有索引名
    pub fn list(&self) -> Vec<&str> {
        self.indexes.keys().map(|s| s.as_str()).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_alt_index_manager() {
        let mut mgr = AltIndexManager::new();
        mgr.get_or_create("users", AltIndexConfig::default());

        {
            let idx = mgr.get_mut("users").unwrap();
            idx.insert(1, 100);
            idx.build();
        }

        let idx = mgr.get_mut("users").unwrap();
        assert_eq!(idx.lookup(1), Some(100));

        assert!(mgr.list().contains(&"users"));
    }
}
